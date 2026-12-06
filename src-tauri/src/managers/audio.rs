use crate::audio_toolkit::{
    audio::{AudioFrameCallback, LevelCallback},
    vad::{
        frames_for_duration_ms, EarshotVad, SmoothedVad, VAD_OFFLINE_HANGOVER_MS, VAD_ONSET_MS,
        VAD_PREFILL_MS, VAD_STREAMING_HANGOVER_MS,
    },
    CaptureSink, CaptureVad, SileroVad, SpeechScorer, VadPolicy, VoiceActivityDetector,
};
use crate::managers::transcription::StreamRouter;
use crate::notices::NoticeCode;
use crate::settings::{get_settings, write_settings, AppSettings, VadBackend};
use crate::utils;
use log::{debug, error, info, trace, warn};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};
use voice_recorder::{Channels, EndReason, ErrorKind, Recorder, RecorderConfig, StartError};

const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const SILERO_VAD_THRESHOLD: f32 = 0.3;
const EARSHOT_VAD_THRESHOLD: f32 = 0.5;

fn set_mute(mute: bool) {
    // Coupe ou rétablit le son du périphérique de sortie par défaut. Échoue
    // en silence si le pilote ne le permet pas.
    unsafe {
        use windows::Win32::{
            Media::Audio::{
                eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
                MMDeviceEnumerator,
            },
            System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
        };

        macro_rules! unwrap_or_return {
            ($expr:expr) => {
                match $expr {
                    Ok(val) => val,
                    Err(_) => return,
                }
            };
        }

        // Initialise la bibliothèque COM pour ce thread.
        // Si elle l'est déjà (ex. par une autre bibliothèque comme Tauri), ceci ne fait rien.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let all_devices: IMMDeviceEnumerator =
            unwrap_or_return!(CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL));
        let default_device =
            unwrap_or_return!(all_devices.GetDefaultAudioEndpoint(eRender, eMultimedia));
        let volume_interface =
            unwrap_or_return!(default_device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None));

        let _ = volume_interface.SetMute(mute, std::ptr::null());
    }
}

/// Lit l'état de sourdine actuel de la sortie système, en miroir de `set_mute`.
///
/// Renvoie `Some(true)`/`Some(false)` quand l'état a pu être déterminé, ou
/// `None` sinon. Les appelants traitent `None` comme « inconnu » et rétablissent
/// le son à l'arrêt par défaut : on ne laisse jamais l'audio de l'utilisateur coupé.
fn get_mute() -> Option<bool> {
    unsafe {
        use windows::Win32::{
            Media::Audio::{
                eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
                MMDeviceEnumerator,
            },
            System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
        };

        // Comme set_mute : ne fait rien si COM est déjà initialisé sur ce thread.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let all_devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let default_device = all_devices
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
        let volume_interface = default_device
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .ok()?;

        Some(volume_interface.GetMute().ok()?.as_bool())
    }
}

/// Rétablit l'état de sourdine du système après notre coupure forcée, à partir de l'état
/// capturé juste avant la coupure. On n'a jamais besoin que de rétablir le son, et seulement
/// quand le système n'était PAS déjà en sourdine avant. Si l'état antérieur était en sourdine,
/// on le laisse ainsi (c'est l'état choisi par l'utilisateur). S'il est inconnu (`None`), on
/// rétablit le son par défaut, pour que l'audio ne reste jamais coupé par notre faute.
fn restore_mute(prev_muted: Option<bool>) {
    if prev_muted != Some(true) {
        set_mute(false);
    }
}

const WHISPER_SAMPLE_RATE: usize = 16000;

/* ──────────────────────────────────────────────────────────────── */

#[derive(Clone, Debug)]
pub enum RecordingState {
    Idle,
    Recording { binding_id: String },
    Stopping,
}

#[derive(Clone, Debug)]
pub enum MicrophoneMode {
    AlwaysOn,
    OnDemand,
}

/// Suit notre « sourdine pendant l'enregistrement » forcée pour pouvoir rendre l'audio de
/// l'utilisateur exactement tel qu'il était. `did_mute` vaut true tant que notre sourdine est active ;
/// `prev_muted` est l'état de sourdine du système capturé juste avant la coupure, qui sert à décider
/// s'il faut rétablir le son à l'arrêt (un système déjà en sourdine le reste).
#[derive(Debug, Default, Clone, Copy)]
struct MuteState {
    did_mute: bool,
    prev_muted: Option<bool>,
}

/// La préférence de micro enregistrée actuellement en vigueur.
enum DesiredMicrophone {
    Default,
    Selected(String),
}

/// Résultat de la résolution de la préférence enregistrée en ID de périphérique de l'enregistreur.
/// `device: None` ouvre le périphérique par défaut du système. Le nom indisponible n'est renseigné
/// que quand l'énumération a réussi et confirmé que le micro habituellement
/// sélectionné par l'utilisateur est absent.
struct MicrophoneResolution {
    device: Option<String>,
    /// L'ID vient de `cached_device` : il est donc peut-être périmé.
    from_cache: bool,
    unavailable_selected_microphone: Option<String>,
}

/// Le détecteur VAD. Un enregistrement l'emprunte pour son sink et `stop` le
/// rend ; un enregistrement qui perd son sink le perd aussi, et le suivant le recharge.
enum VadSlot {
    Unloaded,
    Idle(CaptureVad),
    /// Prêté à l'enregistrement actif. Garde la taille de trame, pour qu'un micro
    /// ouvert entre-temps reçoive quand même des blocs à la taille du VAD.
    Lent {
        frame_samples: usize,
    },
}

/// Un micro ouvert : le flux tourne, qu'il enregistre ou non.
struct OpenMicrophone {
    recorder: Recorder<CaptureSink>,
    /// Levé quand cet enregistreur échoue. C'est son propre drapeau : un gestionnaire d'échec
    /// qui s'exécute en retard ne peut pas marquer en échec un enregistreur de remplacement.
    failed: Arc<AtomicBool>,
}

impl OpenMicrophone {
    fn needs_reopen(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

/// Refus d'un changement de réglage du micro pendant un enregistrement.
const WAIT_FOR_THE_DICTATION: &str = "Attends la fin de la dictée pour changer ce réglage.";

/// L'avis pour un enregistrement qui n'a pas pu démarrer.
pub fn recording_notice_code(error: &anyhow::Error) -> NoticeCode {
    match error
        .downcast_ref::<voice_recorder::Error>()
        .map(voice_recorder::Error::kind)
    {
        Some(ErrorKind::PermissionDenied) => NoticeCode::MicPermissionDenied,
        // Un micro sélectionné absent se rabat sur celui par défaut : ceci
        // signifie donc qu'il n'y a aucun périphérique d'entrée.
        Some(ErrorKind::DeviceUnavailable) => NoticeCode::NoMicrophone,
        _ => NoticeCode::RecordingFailed,
    }
}

/* ──────────────────────────────────────────────────────────────── */

/// Un nouveau détecteur pour `backend`, sans le lissage de l'app : ce qu'enveloppe
/// le VAD d'un enregistrement, et ce qui évalue l'audio pour le découpage des audios longs,
/// pour que chaque chemin utilise le backend sélectionné.
pub fn create_detector(
    backend: VadBackend,
    app_handle: &tauri::AppHandle,
) -> Result<Box<dyn SpeechScorer>, anyhow::Error> {
    Ok(match backend {
        VadBackend::Silero => {
            let vad_path = app_handle
                .path()
                .resolve(
                    "resources/models/silero-vad-v6.2-F32.gguf",
                    tauri::path::BaseDirectory::Resource,
                )
                .map_err(|e| {
                    error!("Failed to resolve VAD path: {e}");
                    anyhow::anyhow!(crate::voice::error_text::VOICE_DETECTION_FAILED)
                })?;
            Box::new(SileroVad::new(vad_path, SILERO_VAD_THRESHOLD).map_err(|e| {
                error!("Failed to create SileroVad: {e:#}");
                anyhow::anyhow!(crate::voice::error_text::VOICE_DETECTION_FAILED)
            })?)
        }
        VadBackend::Earshot => Box::new(EarshotVad::new(EARSHOT_VAD_THRESHOLD).map_err(|e| {
            error!("Failed to create EarshotVad: {e:#}");
            anyhow::anyhow!(crate::voice::error_text::VOICE_DETECTION_FAILED)
        })?),
    })
}

/// Un détecteur pour `backend` avec le lissage d'un enregistrement (pré-roll, attaque,
/// maintien hors ligne) : ce qui garde la parole dans un enregistrement, et ce qui retire
/// le silence des autres audios de la même façon.
pub fn create_smoothed_detector(
    backend: VadBackend,
    app_handle: &tauri::AppHandle,
) -> Result<SmoothedVad, anyhow::Error> {
    let detector: Box<dyn VoiceActivityDetector> = create_detector(backend, app_handle)?;

    // Earshot utilise des trames de 16 ms, Silero de 32 ms. On convertit le profil de
    // capture existant, basé sur le temps, à la taille de trame de chaque détecteur, pour que
    // le choix d'un backend ne raccourcisse ni le pré-roll, ni l'attaque, ni l'audio après la parole.
    let frame_samples = detector.frame_samples();
    Ok(SmoothedVad::new(
        detector,
        frames_for_duration_ms(VAD_PREFILL_MS, frame_samples),
        frames_for_duration_ms(VAD_OFFLINE_HANGOVER_MS, frame_samples),
        frames_for_duration_ms(VAD_ONSET_MS, frame_samples),
    ))
}

fn create_capture_vad(
    backend: VadBackend,
    app_handle: &tauri::AppHandle,
) -> Result<CaptureVad, anyhow::Error> {
    let smoothed_vad = create_smoothed_detector(backend, app_handle)?;
    let frame_samples = smoothed_vad.frame_samples();
    let offline_hangover_frames = frames_for_duration_ms(VAD_OFFLINE_HANGOVER_MS, frame_samples);
    let streaming_hangover_frames =
        frames_for_duration_ms(VAD_STREAMING_HANGOVER_MS, frame_samples);

    info!(
        "Initialized {:?} VAD backend ({} samples/frame)",
        backend, frame_samples
    );

    Ok(CaptureVad::new(
        Box::new(smoothed_vad),
        offline_hangover_frames,
        streaming_hangover_frames,
    ))
}

/// Du 16 kHz mono en blocs de la taille d'une trame VAD, depuis `device` (`None` : le
/// périphérique par défaut du système). `channel` choisit un canal d'entrée, numéroté à partir
/// de zéro ; `None` fait la moyenne de tous.
fn microphone_config(
    device: Option<String>,
    channel: Option<u16>,
    frames_per_chunk: usize,
) -> RecorderConfig {
    RecorderConfig {
        device,
        channels: channel.map_or(Channels::MixToMono, Channels::Only),
        frames_per_chunk: Some(frames_per_chunk),
        ..RecorderConfig::speech()
    }
}

fn open_microphone(config: RecorderConfig) -> Result<OpenMicrophone, voice_recorder::Error> {
    let failed = Arc::new(AtomicBool::new(false));
    let recorder = Recorder::open_with_failure_handler(config, {
        let failed = Arc::clone(&failed);
        // voice-recorder journalise l'échec. Le flux est reconstruit au démarrage
        // suivant ; un enregistrement en cours garde l'audio capturé avant.
        move |_| failed.store(true, Ordering::Release)
    })?;
    Ok(OpenMicrophone { recorder, failed })
}

/// Ouvre avec le canal sélectionné, ou fait la moyenne de tous les canaux si le périphérique
/// ne l'a pas (un autre micro que celui sur lequel il a été choisi).
fn open_microphone_on_channel(
    device: Option<String>,
    channel: Option<u16>,
    frames_per_chunk: usize,
) -> Result<OpenMicrophone, voice_recorder::Error> {
    match open_microphone(microphone_config(device.clone(), channel, frames_per_chunk)) {
        Err(error) if error.kind() == ErrorKind::InvalidChannel => {
            warn!("{error}; averaging all input channels instead");
            open_microphone(microphone_config(device, None, frames_per_chunk))
        }
        result => result,
    }
}

/* ──────────────────────────────────────────────────────────────── */

/// La notification du premier échantillon d'une session d'enregistrement. L'attendre ne
/// bloque jamais le coordinateur des raccourcis : les appelants la confient à un worker dédié.
pub struct RecordingReadiness {
    receiver: mpsc::Receiver<()>,
    generation: u64,
}

impl RecordingReadiness {
    pub fn wait(self) -> bool {
        self.receiver.recv().is_ok()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[derive(Clone)]
pub struct AudioRecordingManager {
    /// Ne jamais affecter directement ce champ : toute écriture passe par
    /// `set_state()`, qui garde `recording_active` synchronisé.
    state: Arc<Mutex<RecordingState>>,
    mode: Arc<Mutex<MicrophoneMode>>,
    app_handle: tauri::AppHandle,

    recorder: Arc<Mutex<Option<OpenMicrophone>>>,
    vad: Arc<Mutex<VadSlot>>,
    /// Canal d'entrée à enregistrer, numéroté à partir de zéro, ou `None` pour faire la moyenne de tous.
    /// Tenu ici plutôt que lu dans les réglages, qui ne sont enregistrés
    /// qu'une fois qu'un changement de canal a rouvert le flux avec succès.
    selected_channel: Arc<Mutex<Option<u16>>>,
    /// Niveaux du spectre pour l'overlay.
    on_levels: LevelCallback,
    /// Trames qui ont passé le VAD pour le streaming en direct, via un `StreamRouter` partagé
    /// (capturé directement, pas via l'état Tauri : voir sa doc).
    on_audio: AudioFrameCallback,
    is_open: Arc<Mutex<bool>>,
    is_recording: Arc<Mutex<bool>>,
    mute_state: Arc<Mutex<MuteState>>,
    close_generation: Arc<AtomicU64>,
    cancel_generation: Arc<AtomicU64>,
    /// Miroir sans verrou de « l'état est dans {Recording, Stopping} »,
    /// tenu à jour par `set_state()`. Le chemin critique `is_recording()` lit CECI
    /// au lieu du mutex std `state`, pour qu'un sondage de l'interface ne puisse plus bloquer
    /// le thread principal/webview quand un worker tient `state` pendant une ouverture ou
    /// fermeture CoreAudio lente.
    recording_active: Arc<AtomicBool>,
    /// Invalide le travail asynchrone d'interface et de carillon lié au premier échantillon quand un
    /// enregistrement est arrêté ou annulé. Cela évite qu'un périphérique lent produise une indication
    /// « prêt » tardive pour une session que l'utilisateur a déjà terminée.
    capture_generation: Arc<AtomicU64>,
    /// Résolution d'un micro *nommé* (celui sélectionné) en son ID de périphérique
    /// d'enregistreur, mise en cache pour que les démarrages d'enregistrement à la demande évitent
    /// une énumération de plus. Indexée par le nom résolu : un changement de réglage la manque
    /// naturellement ; effacée quand une ouverture échoue (périphérique débranché) pour que le
    /// nouvel essai réénumère. Le cas du périphérique par défaut n'est jamais mis en cache :
    /// l'enregistreur résout lui-même le défaut actuel.
    cached_device: Arc<Mutex<Option<(String, String)>>>,
    /// Le dernier enregistrement ne contenait que des échantillons nuls, pas seulement de l'audio sans parole.
    last_input_silent: Arc<AtomicBool>,
}

impl AudioRecordingManager {
    /* ---------- construction ------------------------------------------------ */

    pub fn new(
        app: &tauri::AppHandle,
        stream_router: Arc<StreamRouter>,
    ) -> Result<Self, anyhow::Error> {
        let settings = get_settings(app);
        let mode = if settings.always_on_microphone {
            MicrophoneMode::AlwaysOn
        } else {
            MicrophoneMode::OnDemand
        };

        let on_levels: LevelCallback = {
            let app_handle = app.clone();
            Arc::new(move |levels| utils::emit_levels(&app_handle, &levels))
        };
        let on_audio: AudioFrameCallback = Arc::new(move |frame| stream_router.feed(frame));

        let manager = Self {
            state: Arc::new(Mutex::new(RecordingState::Idle)),
            mode: Arc::new(Mutex::new(mode.clone())),
            app_handle: app.clone(),

            recorder: Arc::new(Mutex::new(None)),
            vad: Arc::new(Mutex::new(VadSlot::Unloaded)),
            selected_channel: Arc::new(Mutex::new(settings.selected_channel)),
            on_levels,
            on_audio,
            is_open: Arc::new(Mutex::new(false)),
            is_recording: Arc::new(Mutex::new(false)),
            mute_state: Arc::new(Mutex::new(MuteState::default())),
            close_generation: Arc::new(AtomicU64::new(0)),
            cancel_generation: Arc::new(AtomicU64::new(0)),
            recording_active: Arc::new(AtomicBool::new(false)),
            capture_generation: Arc::new(AtomicU64::new(0)),
            cached_device: Arc::new(Mutex::new(None)),
            last_input_silent: Arc::new(AtomicBool::new(false)),
        };

        // Toujours actif ? On ouvre immédiatement.
        if matches!(mode, MicrophoneMode::AlwaysOn) {
            manager.start_microphone_stream()?;
        }

        Ok(manager)
    }

    /* ---------- méthodes utilitaires ---------------------------------------- */

    /// La préférence de micro enregistrée actuellement en vigueur.
    fn desired_microphone(&self, settings: &AppSettings) -> DesiredMicrophone {
        match &settings.selected_microphone {
            Some(name) => DesiredMicrophone::Selected(name.clone()),
            None => DesiredMicrophone::Default,
        }
    }

    pub fn invalidate_device_cache(&self) {
        *self.cached_device.lock().unwrap() = None;
    }

    fn resolve_microphone_device(&self, settings: &AppSettings) -> MicrophoneResolution {
        let desired = self.desired_microphone(settings);
        let (device_name, selected_microphone) = match desired {
            DesiredMicrophone::Default => {
                debug!("device resolve: no mic configured -> system default");
                return MicrophoneResolution {
                    device: None,
                    from_cache: false,
                    unavailable_selected_microphone: None,
                };
            }
            DesiredMicrophone::Selected(name) => (name.clone(), Some(name)),
        };

        // Trouvé en cache : on saute l'énumération. Un ID périmé (périphérique débranché)
        // échoue à l'ouverture, où l'appelant invalide et réessaie à neuf.
        if let Some((cached_name, id)) = self.cached_device.lock().unwrap().as_ref() {
            if *cached_name == device_name {
                debug!("device resolve: cache hit for '{}'", device_name);
                return MicrophoneResolution {
                    device: Some(id.clone()),
                    from_cache: true,
                    unavailable_selected_microphone: None,
                };
            }
        }

        // Ne signaler un micro sélectionné comme indisponible que si l'énumération
        // elle-même a réussi. Une erreur d'énumération du backend peut être passagère et
        // ne doit pas effacer la préférence enregistrée de l'utilisateur.
        let enumerate_started = Instant::now();
        let (device, enumeration_succeeded) = match voice_recorder::list_input_devices() {
            Ok(devices) => (
                devices
                    .into_iter()
                    .find(|d| d.name == device_name)
                    .map(|d| d.id),
                true,
            ),
            Err(e) => {
                debug!("Failed to list devices, using default: {}", e);
                (None, false)
            }
        };
        debug!(
            "device resolve: enumerate={:?} (found={})",
            enumerate_started.elapsed(),
            device.is_some()
        );
        if let Some(id) = &device {
            *self.cached_device.lock().unwrap() = Some((device_name, id.clone()));
        }

        let unavailable_selected_microphone = if enumeration_succeeded && device.is_none() {
            selected_microphone
        } else {
            None
        };
        MicrophoneResolution {
            device,
            from_cache: false,
            unavailable_selected_microphone,
        }
    }

    /// Garde les réglages enregistrés et l'interface alignés sur un repli réussi
    /// à l'exécution. Relit d'abord, pour que la reprise ne puisse pas effacer un micro que
    /// l'utilisateur a sélectionné en même temps pendant la reconstruction du flux.
    fn persist_default_microphone_after_fallback(&self, unavailable_name: &str) {
        let mut settings = get_settings(&self.app_handle);
        if settings.selected_microphone.as_deref() != Some(unavailable_name) {
            return;
        }

        settings.selected_microphone = None;
        write_settings(&self.app_handle, settings);
        let _ = self.app_handle.emit(
            "settings-changed",
            serde_json::json!({
                "setting": "selected_microphone",
                "value": "Default"
            }),
        );
    }

    fn schedule_lazy_close(&self) {
        let gen = self.close_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let app = self.app_handle.clone();
        std::thread::spawn(move || {
            std::thread::sleep(STREAM_IDLE_TIMEOUT);
            let rm = app.state::<Arc<AudioRecordingManager>>();
            // Tient le verrou d'état pendant la vérification ET la fermeture pour sérialiser avec
            // try_start_recording, ce qui évite une course où le flux serait fermé
            // sous un enregistrement actif.
            let state = rm.state.lock().unwrap();
            if rm.close_generation.load(Ordering::SeqCst) == gen
                && matches!(*state, RecordingState::Idle)
            {
                // stop_microphone_stream ne prend pas le verrou d'état,
                // le tenir ici est donc sans risque (pas d'interblocage).
                info!(
                    "Closing idle microphone stream after {:?}",
                    STREAM_IDLE_TIMEOUT
                );
                rm.stop_microphone_stream();
            }
        });
    }

    /* ---------- VAD --------------------------------------------------------- */

    pub fn preload_vad(&self) -> Result<(), anyhow::Error> {
        let mut vad = self.vad.lock().unwrap();
        if matches!(*vad, VadSlot::Unloaded) {
            let settings = get_settings(&self.app_handle);
            *vad = VadSlot::Idle(create_capture_vad(settings.vad_backend, &self.app_handle)?);
        }
        Ok(())
    }

    /// Échantillons par trame VAD : la taille de bloc avec laquelle le micro est ouvert.
    fn vad_frame_samples(&self) -> Result<usize, anyhow::Error> {
        self.preload_vad()?;
        match &*self.vad.lock().unwrap() {
            VadSlot::Idle(vad) => Ok(vad.frame_samples()),
            VadSlot::Lent { frame_samples } => Ok(*frame_samples),
            VadSlot::Unloaded => unreachable!("preload_vad just loaded it"),
        }
    }

    /// Prête le détecteur à un enregistrement.
    /// Prête le détecteur à un nouvel enregistrement. Appelé seulement au repos.
    fn lend_vad(&self) -> Result<CaptureVad, anyhow::Error> {
        {
            let mut slot = self.vad.lock().unwrap();
            // Aucun enregistrement n'est actif : un détecteur prêté est donc parti avec un sink perdu.
            if matches!(*slot, VadSlot::Lent { .. }) {
                warn!("The last recording did not return its VAD detector; reloading it");
                *slot = VadSlot::Unloaded;
            }
        }
        self.preload_vad()?;
        let mut slot = self.vad.lock().unwrap();
        match std::mem::replace(&mut *slot, VadSlot::Unloaded) {
            VadSlot::Idle(vad) => {
                *slot = VadSlot::Lent {
                    frame_samples: vad.frame_samples(),
                };
                Ok(vad)
            }
            other => {
                *slot = other;
                warn!("VAD is not available");
                Err(anyhow::anyhow!(
                    crate::voice::error_text::VOICE_DETECTION_FAILED
                ))
            }
        }
    }

    fn return_vad(&self, vad: CaptureVad) {
        *self.vad.lock().unwrap() = VadSlot::Idle(vad);
    }

    /* ---------- cycle de vie du micro --------------------------------------- */

    /// Applique la sourdine si mute_while_recording est activé et que le flux est ouvert.
    /// Capture d'abord l'état de sourdine antérieur du système pour que `remove_mute` puisse
    /// le rétablir au lieu de rétablir le son sans condition.
    pub fn apply_mute(&self) {
        let settings = get_settings(&self.app_handle);
        if !settings.mute_while_recording {
            return;
        }

        // Ordre des verrous : is_open avant mute_state (comme stop_microphone_stream).
        let is_open = self.is_open.lock().unwrap();
        let mut mute_guard = self.mute_state.lock().unwrap();
        // Déjà en sourdine dans cette session : ne pas recapturer, sinon une application en double
        // ou tardive écraserait prev_muted avec notre propre état de sourdine forcée et
        // laisserait l'audio coupé à l'arrêt.
        if mute_guard.did_mute {
            return;
        }
        if *is_open {
            mute_guard.prev_muted = get_mute();
            set_mute(true);
            mute_guard.did_mute = true;
            debug!("Mute applied (prev_muted={:?})", mute_guard.prev_muted);
        }
    }

    /// Retire la sourdine si elle a été appliquée, en rétablissant l'état de sourdine antérieur
    /// du système (un système déjà en sourdine avant l'enregistrement le reste).
    pub fn remove_mute(&self) {
        let mut mute_guard = self.mute_state.lock().unwrap();
        if mute_guard.did_mute {
            restore_mute(mute_guard.prev_muted);
            mute_guard.did_mute = false;
            debug!(
                "Mute removed (restored prev_muted={:?})",
                mute_guard.prev_muted
            );
        }
    }

    pub fn start_microphone_stream(&self) -> Result<(), anyhow::Error> {
        let mut open_flag = self.is_open.lock().unwrap();
        if *open_flag {
            // `is_open` note seulement qu'on a ouvert un flux, pas qu'il tourne
            // encore. Si l'enregistreur a échoué depuis (micro débranché,
            // bloqué, permission retirée), on le reconstruit avant l'enregistrement
            // suivant au lieu de confier à l'appelant un enregistreur en échec.
            let needs_reopen = self
                .recorder
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(OpenMicrophone::needs_reopen);

            if !needs_reopen {
                // trace, pas debug : avec la vérification de vie dans
                // try_start_recording, ceci se déclenche maintenant à chaque appui de touche en
                // mode toujours actif.
                trace!("Microphone stream already active");
                return Ok(());
            }

            warn!("Microphone stream failed; reopening");

            // Démonté en ligne plutôt que via stop_microphone_stream(), qui
            // prend le verrou `is_open` qu'on tient déjà.
            {
                let mut mute_guard = self.mute_state.lock().unwrap();
                if mute_guard.did_mute {
                    restore_mute(mute_guard.prev_muted);
                    mute_guard.did_mute = false;
                }
            }
            let failed = self.recorder.lock().unwrap().take();
            if let Some(microphone) = failed {
                self.close_microphone(microphone);
            }
            *open_flag = false;
            self.invalidate_device_cache();
            // On passe au même chemin de résolution à neuf et de repli que celui utilisé
            // quand un flux à la demande s'ouvre après le débranchement de son périphérique.
        }

        let start_time = Instant::now();

        // Pas de sourdine immédiate : l'appelant s'en charge après le retour sonore.
        // Le flux précédent a rétabli l'audio à sa fermeture, donc did_mute devrait déjà
        // valoir false ici ; si ce n'est pas le cas, on rétablit plutôt que d'effacer seulement
        // le drapeau, ce qui laisserait l'audio du système coupé.
        {
            let mut mute_guard = self.mute_state.lock().unwrap();
            if mute_guard.did_mute {
                restore_mute(mute_guard.prev_muted);
                mute_guard.did_mute = false;
            }
        }

        // Lit le périphérique sélectionné dans les réglages.
        // Pas d'énumération préalable ici : quand rien n'est configuré,
        // l'enregistreur résout lui-même le périphérique par défaut, et une machine sans aucun
        // périphérique d'entrée échoue dans open() avec `DeviceUnavailable`.
        let settings = get_settings(&self.app_handle);
        let resolve_started = Instant::now();
        let mut resolution = self.resolve_microphone_device(&settings);
        let resolve_elapsed = resolve_started.elapsed();

        // S'assure que le VAD est chargé s'il ne l'était pas pour une raison quelconque ; sa taille
        // de trame est la taille de bloc.
        let vad_started = Instant::now();
        let frames_per_chunk = self.vad_frame_samples()?;
        let vad_elapsed = vad_started.elapsed();

        let channel = *self.selected_channel.lock().unwrap();
        let open_started = Instant::now();
        let microphone = match open_microphone_on_channel(
            resolution.device.clone(),
            channel,
            frames_per_chunk,
        ) {
            Err(first_err) if resolution.from_cache => {
                // L'ID de périphérique en cache est peut-être périmé (débranché).
                // On le résout de nouveau à partir d'une énumération fraîche et on réessaie une fois avant
                // de remonter l'erreur.
                warn!("Recorder open failed ({first_err}); re-resolving device and retrying once");
                self.invalidate_device_cache();
                resolution = self.resolve_microphone_device(&settings);
                open_microphone_on_channel(resolution.device.clone(), channel, frames_per_chunk)
            }
            result => result,
        }?;
        debug!(
            "mic stream breakdown: device_resolve={:?} vad_ensure={:?} open={:?}",
            resolve_elapsed,
            vad_elapsed,
            open_started.elapsed()
        );
        *self.recorder.lock().unwrap() = Some(microphone);

        *open_flag = true;
        if let Some(unavailable_name) = resolution.unavailable_selected_microphone {
            // À faire seulement après l'ouverture réussie du flux par défaut. Un
            // repli raté ne doit pas effacer la préférence de micro de l'utilisateur.
            self.persist_default_microphone_after_fallback(&unavailable_name);
        }
        // Le flux tourne, mais le périphérique ne livre peut-être pas encore d'audio
        // (le Bluetooth peut prendre des secondes) ; la disponibilité d'un enregistrement attend
        // son premier bloc.
        info!(
            "Microphone stream initialized in {:?}",
            start_time.elapsed()
        );
        Ok(())
    }

    pub fn stop_microphone_stream(&self) {
        let mut open_flag = self.is_open.lock().unwrap();
        if !*open_flag {
            return;
        }

        {
            let mut mute_guard = self.mute_state.lock().unwrap();
            if mute_guard.did_mute {
                restore_mute(mute_guard.prev_muted);
            }
            mute_guard.did_mute = false;
        }

        let microphone = self.recorder.lock().unwrap().take();
        if let Some(microphone) = microphone {
            self.close_microphone(microphone);
        }

        *open_flag = false;
        debug!("Microphone stream stopped");
    }

    /// Ferme un micro, en jetant d'abord tout enregistrement en cours dessus (son
    /// détecteur revient).
    fn close_microphone(&self, microphone: OpenMicrophone) {
        let mut is_recording = self.is_recording.lock().unwrap();
        if *is_recording {
            let _ = self.collect_recording(&microphone);
            *is_recording = false;
        }
        if let Err(e) = microphone.recorder.close() {
            warn!("Closing the microphone failed: {e}");
        }
    }

    /// Arrête l'enregistrement sur `microphone`, en renvoyant son audio et en reprenant
    /// le détecteur qu'il avait emprunté.
    fn collect_recording(&self, microphone: &OpenMicrophone) -> Vec<f32> {
        match microphone.recorder.stop() {
            Ok(stopped) => {
                match &stopped.end_reason {
                    EndReason::StopCalled => {}
                    EndReason::RecorderFailed(error) => {
                        microphone.failed.store(true, Ordering::Release);
                        warn!("Recording cut short by a microphone failure; keeping the audio before it: {error}");
                    }
                    EndReason::SinkPanicked(message) => {
                        error!("Recording cut short; audio processing panicked: {message}");
                    }
                }
                if stopped.dropped_frames > 0 {
                    warn!(
                        "Recording completed after dropping {} microphone frames",
                        stopped.dropped_frames
                    );
                }
                let captured = stopped.sink.finish();
                self.return_vad(captured.vad);
                self.last_input_silent
                    .store(captured.input_silent, Ordering::Release);
                captured.samples
            }
            Err(e) => {
                // L'enregistrement et son détecteur sont perdus avec le sink.
                error!("Failed to stop recording: {e}");
                self.last_input_silent.store(false, Ordering::Release);
                if e.kind() != ErrorKind::NotRecording {
                    microphone.failed.store(true, Ordering::Release);
                }
                *self.vad.lock().unwrap() = VadSlot::Unloaded;
                Vec::new()
            }
        }
    }

    /* ---------- changement de mode ------------------------------------------ */

    pub fn update_mode(&self, new_mode: MicrophoneMode) -> Result<(), anyhow::Error> {
        let cur_mode = self.mode.lock().unwrap().clone();

        match (cur_mode, &new_mode) {
            (MicrophoneMode::AlwaysOn, MicrophoneMode::OnDemand) => {
                if matches!(*self.state.lock().unwrap(), RecordingState::Idle) {
                    self.close_generation.fetch_add(1, Ordering::SeqCst);
                    self.stop_microphone_stream();
                }
            }
            (MicrophoneMode::OnDemand, MicrophoneMode::AlwaysOn) => {
                self.close_generation.fetch_add(1, Ordering::SeqCst);
                self.start_microphone_stream()?;
            }
            _ => {}
        }

        *self.mode.lock().unwrap() = new_mode;
        Ok(())
    }

    /* ---------- enregistrement ---------------------------------------------- */

    /// Le seul endroit où `state` est écrit. Dérive `recording_active` (le
    /// miroir sans verrou lu par `is_recording()`) de la nouvelle valeur elle-même,
    /// pour que les deux ne puissent jamais diverger : une nouvelle variante de `RecordingState`
    /// n'a besoin de voir son appartenance à l'ensemble actif décidée qu'ici, une seule fois.
    fn set_state(&self, guard: &mut RecordingState, new_state: RecordingState) {
        *guard = new_state;
        self.recording_active.store(
            matches!(
                *guard,
                RecordingState::Recording { .. } | RecordingState::Stopping
            ),
            Ordering::SeqCst,
        );
    }

    pub fn try_start_recording(
        &self,
        binding_id: &str,
        vad_policy: VadPolicy,
    ) -> Result<RecordingReadiness, anyhow::Error> {
        let mut state = self.state.lock().unwrap();
        if !matches!(*state, RecordingState::Idle) {
            return Err(anyhow::anyhow!(crate::voice::error_text::ALREADY_RECORDING));
        }

        // Annule toute fermeture différée en attente (sans effet en mode toujours actif, où
        // aucune fermeture n'est jamais planifiée).
        self.close_generation.fetch_add(1, Ordering::SeqCst);

        // Un enregistreur peut échouer juste avant ce démarrage, avant son gestionnaire
        // d'échec ; le démarrage le signale alors. On rouvre et on réessaie une fois.
        let mut reopened = false;
        loop {
            // Ouvre le flux en mode à la demande. En mode toujours actif, le flux
            // est normalement déjà ouvert et ceci n'est qu'une vérification de vie peu coûteuse,
            // mais si l'enregistreur a échoué (périphérique déconnecté), il reconstruit le
            // flux au lieu de laisser tous les démarrages suivants coincés.
            if let Err(e) = self.start_microphone_stream() {
                error!("Failed to open microphone stream: {e}");
                return Err(e);
            }

            let (ready_tx, receiver) = mpsc::channel();
            let sink = CaptureSink::new(
                self.lend_vad()?,
                vad_policy,
                Arc::clone(&self.on_levels),
                Arc::clone(&self.on_audio),
                ready_tx,
            );

            let recorder = self.recorder.lock().unwrap();
            let Some(microphone) = recorder.as_ref() else {
                self.return_vad(sink.into_vad());
                warn!("Recorder not available");
                return Err(anyhow::anyhow!(
                    crate::voice::error_text::RECORDER_NOT_READY
                ));
            };
            match microphone.recorder.start(sink) {
                Ok(()) => {
                    let generation = self.capture_generation.fetch_add(1, Ordering::AcqRel) + 1;
                    *self.is_recording.lock().unwrap() = true;
                    self.set_state(
                        &mut state,
                        RecordingState::Recording {
                            binding_id: binding_id.to_string(),
                        },
                    );
                    debug!("Recording requested for binding {binding_id}");
                    return Ok(RecordingReadiness {
                        receiver,
                        generation,
                    });
                }
                Err(StartError { error, sink }) => {
                    self.return_vad(sink.into_vad());
                    if reopened || error.kind() == ErrorKind::AlreadyRecording {
                        return Err(anyhow::Error::new(error).context("Failed to start recorder"));
                    }
                    warn!("Microphone failed before this recording ({error}); reopening");
                    microphone.failed.store(true, Ordering::Release);
                    reopened = true;
                }
            }
        }
    }

    /// Remplace l'implémentation du VAD au repos. Si le flux du micro est
    /// actuellement chaud (mode toujours actif ou fermeture différée), il est rouvert avec la
    /// taille de bloc du nouveau détecteur avant de signaler le succès. Une réouverture ratée
    /// rétablit le détecteur précédent pour que le réglage enregistré puisse rester inchangé.
    pub fn update_vad_backend(&self, backend: VadBackend) -> Result<(), anyhow::Error> {
        let state = self.state.lock().unwrap();
        if !matches!(*state, RecordingState::Idle) {
            return Err(anyhow::anyhow!(WAIT_FOR_THE_DICTATION));
        }

        let replacement = create_capture_vad(backend, &self.app_handle)?;
        let was_open = *self.is_open.lock().unwrap();

        // Invalide toute fermeture différée avant d'échanger le détecteur.
        self.close_generation.fetch_add(1, Ordering::SeqCst);
        if was_open {
            self.stop_microphone_stream();
        }

        let previous =
            std::mem::replace(&mut *self.vad.lock().unwrap(), VadSlot::Idle(replacement));
        if was_open {
            if let Err(change_error) = self.start_microphone_stream() {
                *self.vad.lock().unwrap() = previous;

                if let Err(rollback_error) = self.start_microphone_stream() {
                    error!(
                        "Failed to restore microphone stream after VAD backend change failed: {rollback_error}"
                    );
                }
                warn!(
                    "Failed to reopen microphone with {:?} VAD: {change_error:#}",
                    backend
                );
                return Err(anyhow::anyhow!(crate::voice::error_text::recording(
                    &change_error
                )));
            }
        }

        info!("VAD backend changed to {:?}", backend);
        drop(state);
        Ok(())
    }

    pub fn update_selected_device(&self) -> Result<(), anyhow::Error> {
        // Réglages du périphérique modifiés : on réénumère le périphérique et on relance la capture.
        self.invalidate_device_cache();
        let was_open = *self.is_open.lock().unwrap();
        if was_open {
            self.close_generation.fetch_add(1, Ordering::SeqCst);
            self.stop_microphone_stream();
            self.start_microphone_stream()?;
        }
        Ok(())
    }

    pub fn update_selected_channel(
        &self,
        selected_channel: Option<u16>,
    ) -> Result<(), anyhow::Error> {
        // Sérialise avec le démarrage et l'arrêt de l'enregistrement. Relancer une capture active
        // jetterait ses échantillons et désynchroniserait l'état d'enregistrement du gestionnaire
        // par rapport au nouvel enregistreur.
        let state = self.state.lock().unwrap();
        if !matches!(*state, RecordingState::Idle) {
            return Err(anyhow::anyhow!(WAIT_FOR_THE_DICTATION));
        }

        let was_open = *self.is_open.lock().unwrap();
        if was_open {
            self.close_generation.fetch_add(1, Ordering::SeqCst);
            self.stop_microphone_stream();
        }
        let previous_channel = std::mem::replace(
            &mut *self.selected_channel.lock().unwrap(),
            selected_channel,
        );
        if was_open {
            if let Err(error) = self.start_microphone_stream() {
                *self.selected_channel.lock().unwrap() = previous_channel;
                return Err(error);
            }
        }
        drop(state);
        Ok(())
    }

    /// Invalide immédiatement le travail d'interface et de retour sonore lié au premier échantillon.
    /// Appelé au début de l'arrêt, avant que la vidange plus lente de la capture commence.
    pub fn invalidate_recording_readiness(&self) {
        self.capture_generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn is_recording_readiness_current(&self, generation: u64) -> bool {
        self.capture_generation.load(Ordering::Acquire) == generation
    }

    pub fn cancel_generation(&self) -> u64 {
        self.cancel_generation.load(Ordering::Acquire)
    }

    /// Indique si le périphérique du dernier enregistrement arrêté n'a envoyé que du silence numérique.
    pub fn last_input_silent(&self) -> bool {
        self.last_input_silent.load(Ordering::Acquire)
    }

    pub fn was_cancelled_since(&self, generation: u64) -> bool {
        self.cancel_generation.load(Ordering::Acquire) != generation
    }

    pub fn stop_recording(&self, binding_id: &str, cancel_generation: u64) -> Option<Vec<f32>> {
        self.invalidate_recording_readiness();
        let mut state = self.state.lock().unwrap();

        match *state {
            RecordingState::Recording {
                binding_id: ref active,
            } if active == binding_id => {
                self.set_state(&mut state, RecordingState::Stopping);
                drop(state);

                // Continue éventuellement d'enregistrer un peu plus longtemps pour capter l'audio de fin.
                // Seul le réglage explicite de l'utilisateur le fait ; le VAD de streaming ne doit pas
                // ajouter de temps de capture caché après le relâchement.
                let settings = get_settings(&self.app_handle);
                let buffer_ms = settings.extra_recording_buffer_ms;
                if buffer_ms > 0 {
                    debug!(
                        "Extra recording buffer: sleeping {}ms before stopping",
                        buffer_ms
                    );
                    let started = Instant::now();
                    let buffer = Duration::from_millis(buffer_ms);
                    while started.elapsed() < buffer {
                        if self.was_cancelled_since(cancel_generation) {
                            debug!("Recording stop cancelled during extra buffer");
                            break;
                        }
                        let remaining = buffer.saturating_sub(started.elapsed());
                        std::thread::sleep(remaining.min(Duration::from_millis(25)));
                    }
                }

                let samples = match self.recorder.lock().unwrap().as_ref() {
                    Some(microphone) => self.collect_recording(microphone),
                    None => {
                        error!("Recorder not available");
                        self.last_input_silent.store(false, Ordering::Release);
                        Vec::new()
                    }
                };

                *self.is_recording.lock().unwrap() = false;
                self.set_state(&mut self.state.lock().unwrap(), RecordingState::Idle);

                // En mode à la demande, ferme le micro (de façon différée si le réglage est activé)
                if matches!(*self.mode.lock().unwrap(), MicrophoneMode::OnDemand) {
                    if get_settings(&self.app_handle).lazy_stream_close {
                        self.schedule_lazy_close();
                    } else {
                        self.stop_microphone_stream();
                    }
                }

                if self.was_cancelled_since(cancel_generation) {
                    debug!("Recording stop cancelled; discarding captured samples");
                    return None;
                }

                // Complète si c'est très court
                let s_len = samples.len();
                // debug!("Got {} samples", s_len);
                if s_len < WHISPER_SAMPLE_RATE && s_len > 0 {
                    let mut padded = samples;
                    padded.resize(WHISPER_SAMPLE_RATE * 5 / 4, 0.0);
                    Some(padded)
                } else {
                    Some(samples)
                }
            }
            _ => None,
        }
    }
    pub fn is_recording(&self) -> bool {
        // Sans verrou : reflète l'appartenance de `state` à {Recording, Stopping} via
        // un atomique tenu à jour par `set_state()`. Sondé depuis le thread webview/principal,
        // donc NE DOIT PAS prendre le mutex `state` (un worker peut le tenir
        // pendant une ouverture ou fermeture CoreAudio lente → interblocage du thread principal,
        // interface gelée).
        self.recording_active.load(Ordering::SeqCst)
    }

    /// Annule tout enregistrement en cours sans renvoyer d'échantillons audio
    pub fn cancel_recording(&self) {
        self.invalidate_recording_readiness();
        self.cancel_generation.fetch_add(1, Ordering::AcqRel);
        let mut state = self.state.lock().unwrap();

        match *state {
            RecordingState::Recording { .. } => {
                self.set_state(&mut state, RecordingState::Idle);
                drop(state);

                if let Some(microphone) = self.recorder.lock().unwrap().as_ref() {
                    let _ = self.collect_recording(microphone); // Jette le résultat
                }

                *self.is_recording.lock().unwrap() = false;

                // En mode à la demande, ferme le micro (de façon différée si le réglage est activé)
                if matches!(*self.mode.lock().unwrap(), MicrophoneMode::OnDemand) {
                    if get_settings(&self.app_handle).lazy_stream_close {
                        self.schedule_lazy_close();
                    } else {
                        self.stop_microphone_stream();
                    }
                }
            }
            RecordingState::Stopping => {
                debug!("Cancellation requested while recording is stopping");
            }
            RecordingState::Idle => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une erreur d'enregistreur, sans toucher à un périphérique : la requête est rejetée
    /// avant d'en ouvrir un.
    fn recorder_error() -> voice_recorder::Error {
        let config = RecorderConfig {
            sample_rate: Some(0),
            ..RecorderConfig::speech()
        };
        match Recorder::<CaptureSink>::open(config) {
            Err(error) => error,
            Ok(_) => panic!("a 0 Hz output rate should be rejected"),
        }
    }

    #[test]
    fn recorder_errors_are_classified_through_added_context() {
        let error = recorder_error();
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);

        let wrapped = anyhow::Error::new(error).context("Failed to start recorder");
        assert_eq!(
            wrapped
                .downcast_ref::<voice_recorder::Error>()
                .map(voice_recorder::Error::kind),
            Some(ErrorKind::UnsupportedFormat)
        );
        assert_eq!(recording_notice_code(&wrapped), NoticeCode::RecordingFailed);
    }

    #[test]
    fn errors_from_outside_the_recorder_are_unknown() {
        assert_eq!(
            recording_notice_code(&anyhow::anyhow!(
                crate::voice::error_text::ALREADY_RECORDING
            )),
            NoticeCode::RecordingFailed
        );
    }

    #[test]
    fn microphone_config_maps_the_selected_channel() {
        let all = microphone_config(None, None, 480);
        assert_eq!(all.channels, Channels::MixToMono);
        assert_eq!(all.sample_rate, Some(16_000));
        assert_eq!(all.frames_per_chunk, Some(480));

        let second = microphone_config(Some("id".into()), Some(1), 256);
        assert_eq!(second.channels, Channels::Only(1));
        assert_eq!(second.device.as_deref(), Some("id"));
        assert_eq!(second.frames_per_chunk, Some(256));
    }
}
