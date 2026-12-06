use crate::audio_toolkit::chunking;
use crate::audio_toolkit::{
    apply_custom_words, detect_output_language, normalize_transcription_output,
    remove_filler_words, OutputLanguageEvidence,
};
use crate::chinese_script::{chinese_variety_for_text, convert_chinese_script};
use crate::engine_supervisor::{
    CancelMark, DeviceInfo, DeviceSelector, EngineError, EngineSupervisor, LoadSpec, LoadedInfo,
    Unloading,
};
use crate::language_detection::speech::speech_head;
use crate::language_detection::{
    IdentifyError, LanguageDecision, LanguageDetector, LanguageSource, Plan,
};
use crate::managers::audio::{create_smoothed_detector, AudioRecordingManager};
use crate::managers::model::ModelManager;
use crate::notices::{self, Notice, NoticeCode, NoticeSource};
use crate::overlay;
use crate::settings::{
    get_settings, AppSettings, ChineseScript, ModelUnloadTimeout, TranscribeAcceleratorSetting,
};
use anyhow::Result;
use chunked::{ChunkSetup, ChunkedDecode};
use live::LiveSession;
use log::{debug, error, info, warn};
use policy::{batch_decode, live_decode, BatchDecode, ModelTraits};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use tauri::{AppHandle, Emitter, Manager};
use tauri_specta::Event;
use transcribe_cpp::{Backend, RunOptions, Task, Transcript};

mod chunked;
mod job;
mod live;
pub mod policy;

pub use job::ChunkControl;

const STREAM_PERF_LOG_INTERVAL: Duration = Duration::from_secs(5);

pub(crate) fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelStateEvent {
    pub event_type: String,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub error: Option<String>,
}

/// Instantané de transcription en direct émis vers l'overlay pendant un run en streaming.
/// `committed` est le préfixe en ajout seul, sans scintillement ; `tentative` est le
/// suffixe volatil que le modèle peut encore réécrire.
#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
pub struct StreamTextEvent {
    pub committed: String,
    pub tentative: String,
}

/// Phase de la carte d'overlay du streaming, émise pour piloter l'état de son interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum StreamPhase {
    /// Réception de l'audio / texte en direct (ou attente du début du flux). Rust
    /// n'émet pas cette phase aujourd'hui ; le front démarre dans cette phase et Rust n'émet
    /// que les transitions qui en sortent.
    Listening,
    /// Finalisation ou post-traitement : afficher un indicateur de chargement.
    Working,
}

/// Nature sémantique de la phase « en cours », qui sert à localiser le libellé de l'indicateur.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum StreamWorkKind {
    Transcribing,
    Polishing,
}

/// Émis pour faire passer l'overlay du streaming sur un indicateur de travail en cours.
#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
pub struct StreamPhaseEvent {
    pub phase: StreamPhase,
    /// Présent seulement quand `phase` vaut `Working`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<StreamWorkKind>,
}

/// Commandes envoyées au thread worker du streaming. Les trames audio et la demande de
/// finalisation passent par le même canal : l'ordre FIFO garantit que chaque trame injectée
/// est traitée avant l'exécution du finalize.
enum StreamCmd {
    Feed(Vec<f32>),
    /// Vide le décodage en direct et répond avec ce qu'il a décodé, ou `None` s'il
    /// n'y a aucun résultat en direct utilisable (l'appelant doit se rabattre sur la
    /// transcription par lot). `Err(Cancelled)` si le finalize lui-même a été annulé.
    /// `samples` est la longueur de l'enregistrement entier, pour qu'un décodage par tronçons
    /// vérifie qu'il a tout vu.
    Finalize {
        reply: mpsc::Sender<StreamFinalizeReply>,
        samples: usize,
    },
    Cancel,
}

type StreamFinalizeReply = Result<Option<RunOutcome>, EngineError>;

/// Achemine les trames audio en temps réel vers le worker de streaming actif. Partagé entre
/// le [`TranscriptionManager`] (qui ouvre et ferme la route) et le callback par trame de
/// l'enregistreur audio (qui injecte les trames). L'enregistreur détient directement un
/// `Arc<StreamRouter>` : une trame sans flux en attente ne coûte qu'une lecture atomique
/// relaxée, sans consultation de l'état Tauri ni prise de mutex.
pub struct StreamRouter {
    /// La route du worker de streaming actif, présente de `start_stream`
    /// jusqu'à `finalize_live`/`cancel_stream`.
    route: Mutex<Option<Route>>,
    /// Vrai tant qu'un flux est en attente ou actif (canal ouvert). Le callback audio
    /// le vérifie d'abord pour éviter de prendre le mutex quand aucun flux ne tourne.
    open: Arc<AtomicBool>,
}

/// Le canal de commandes d'un worker de streaming.
struct Route {
    tx: mpsc::Sender<StreamCmd>,
    /// Levé par `cancel_stream`, pour que le worker jette l'audio encore en file devant
    /// le `Cancel` au lieu de le décoder.
    cancelled: Arc<AtomicBool>,
}

impl StreamRouter {
    fn new() -> Self {
        Self {
            route: Mutex::new(None),
            open: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Ouvre un nouveau canal de commandes pour une nouvelle session de streaming, et renvoie le
    /// récepteur que le worker doit vider ainsi que son drapeau d'annulation. L'appelant doit
    /// s'assurer qu'aucun canal précédent n'est encore ouvert.
    fn open(&self) -> (mpsc::Receiver<StreamCmd>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel::<StreamCmd>();
        let cancelled = Arc::new(AtomicBool::new(false));
        *self.route.lock().unwrap() = Some(Route {
            tx,
            cancelled: Arc::clone(&cancelled),
        });
        self.open.store(true, Ordering::Relaxed);
        (rx, cancelled)
    }

    /// Sort la route (ce qui ferme le canal aux nouvelles injections), pour que l'appelant
    /// puisse envoyer la commande finale `Finalize`/`Cancel`.
    fn take(&self) -> Option<Route> {
        self.open.store(false, Ordering::Relaxed);
        self.route.lock().unwrap().take()
    }

    /// Lâche le canal et le marque fermé sans envoyer de commande finale (utilisé
    /// quand le worker sort sans échange finalize/cancel).
    fn clear(&self) {
        self.open.store(false, Ordering::Relaxed);
        *self.route.lock().unwrap() = None;
    }

    /// Transmet une trame 16 kHz au worker de streaming actif. Opération vide peu coûteuse (une
    /// seule lecture atomique relaxée) quand aucun flux n'est en attente.
    pub fn feed(&self, frame: &[f32]) {
        if !self.open.load(Ordering::Relaxed) {
            return;
        }
        if let Some(route) = self.route.lock().unwrap().as_ref() {
            let _ = route.tx.send(StreamCmd::Feed(frame.to_vec()));
        }
    }

    /// Indique si un flux est en attente ou actif.
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }
}

/// Garde RAII qui efface le drapeau `is_loading` et prévient les attentes au drop.
/// Garantit que le drapeau de chargement est toujours remis à zéro, même sur retour anticipé ou panique.
pub struct LoadingGuard {
    is_loading: Arc<Mutex<bool>>,
    loading_condvar: Arc<Condvar>,
}

impl Drop for LoadingGuard {
    fn drop(&mut self) {
        // On se remet d'un mutex empoisonné au lieu de paniquer :
        // une panique dans Drop appelle abort().
        let mut is_loading = match self.is_loading.lock() {
            Ok(g) => g,
            Err(e) => {
                warn!("Recovered poisoned is_loading mutex during LoadingGuard drop — a panic occurred earlier this session");
                e.into_inner()
            }
        };
        *is_loading = false;
        self.loading_condvar.notify_all();
    }
}

/// Garde RAII qui efface les drapeaux du worker de streaming à toute sortie du worker :
/// retour normal, retour anticipé, ou panique qui déroule le thread worker détaché.
/// Des jetons empêchent un worker plus ancien d'effacer l'état d'un worker plus récent
/// si une course entre démarrage et finalisation passait un jour entre les mailles.
struct StreamWorkerGuard {
    worker_id: u64,
    active_stream_worker: Arc<AtomicU64>,
    stream_active: Arc<AtomicBool>,
}

impl Drop for StreamWorkerGuard {
    fn drop(&mut self) {
        if self.active_stream_worker.load(Ordering::Acquire) == self.worker_id {
            self.stream_active.store(false, Ordering::Release);
        }
        let _ = self.active_stream_worker.compare_exchange(
            self.worker_id,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

#[derive(Clone)]
pub struct TranscriptionManager {
    /// Le moteur transcribe-cpp : possède le processus worker, son modèle, et la
    /// reprise après plantages et blocages.
    engine: EngineSupervisor,
    model_manager: Arc<ModelManager>,
    app_handle: AppHandle,
    current_model_id: Arc<Mutex<Option<String>>>,
    last_activity: Arc<AtomicU64>,
    shutdown_signal: Arc<AtomicBool>,
    watcher_handle: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    is_loading: Arc<Mutex<bool>>,
    loading_condvar: Arc<Condvar>,
    reload_model_on_next_use: Arc<AtomicBool>,
    /// Achemine les trames audio en temps réel vers le worker de streaming actif ; voir
    /// [`StreamRouter`]. Partagé avec l'enregistreur audio pour que les injections par trame
    /// évitent l'état Tauri et le verrou du gestionnaire.
    router: Arc<StreamRouter>,
    /// Vrai seulement pendant qu'un flux transcribe-cpp est réellement en vol (levé par
    /// le worker une fois le flux démarré). Sert aux décisions de l'overlay et de l'interface.
    stream_active: Arc<AtomicBool>,
    /// Le streaming utilise trois drapeaux indépendants : route ouverte = les trames doivent
    /// être acheminées, worker actif = aucun second worker ne peut démarrer, flux actif = l'interface
    /// doit montrer une session en direct.
    ///
    /// Source d'ids monotone pour les workers de flux ; zéro signifie « aucun worker ».
    next_stream_worker_id: Arc<AtomicU64>,
    /// Non nul tant qu'un worker de flux existe, même s'il n'a pas encore emprunté le moteur.
    /// Cela empêche un second worker de démarrer après que finalize/cancel a fermé
    /// le routeur mais avant que le premier worker soit entièrement sorti.
    active_stream_worker: Arc<AtomicU64>,
    /// Vrai tant qu'une tâche d'arrière-plan est en file ou en cours. Elle retient le modèle,
    /// pour qu'une transcription ne soit jamais écrite par deux modèles.
    job_active: Arc<AtomicBool>,
    /// Le détecteur de langue parlée de l'app, chargé dans ce processus à la première
    /// utilisation et déchargé avec le modèle.
    language_detector: Arc<LanguageDetector>,
}

impl TranscriptionManager {
    pub fn new(app_handle: &AppHandle, model_manager: Arc<ModelManager>) -> Result<Self> {
        let manager = Self {
            engine: EngineSupervisor::new(!transcribe_gpu_disabled_for_host()),
            model_manager,
            app_handle: app_handle.clone(),
            current_model_id: Arc::new(Mutex::new(None)),
            last_activity: Arc::new(AtomicU64::new(Self::now_ms())),
            shutdown_signal: Arc::new(AtomicBool::new(false)),
            watcher_handle: Arc::new(Mutex::new(None)),
            is_loading: Arc::new(Mutex::new(false)),
            loading_condvar: Arc::new(Condvar::new()),
            reload_model_on_next_use: Arc::new(AtomicBool::new(false)),
            router: Arc::new(StreamRouter::new()),
            stream_active: Arc::new(AtomicBool::new(false)),
            next_stream_worker_id: Arc::new(AtomicU64::new(1)),
            active_stream_worker: Arc::new(AtomicU64::new(0)),
            job_active: Arc::new(AtomicBool::new(false)),
            language_detector: Arc::new(LanguageDetector::default()),
        };

        // Démarre le surveillant d'inactivité
        {
            let app_handle_cloned = app_handle.clone();
            let manager_cloned = manager.clone();
            let shutdown_signal = manager.shutdown_signal.clone();
            let handle = thread::spawn(move || {
                debug!("Idle watcher thread started");
                while !shutdown_signal.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(10)); // Vérifie toutes les 10 secondes

                    // Revérifie le signal d'arrêt après le sommeil
                    if shutdown_signal.load(Ordering::Relaxed) {
                        break;
                    }

                    let settings = get_settings(&app_handle_cloned);
                    let timeout = settings.model_unload_timeout;

                    // On saute Immediately : cette variante est gérée par
                    // maybe_unload_immediately() après chaque transcription.
                    // La traiter ici comme 0 s déchargerait le modèle en plein enregistrement.
                    if timeout == ModelUnloadTimeout::Immediately {
                        continue;
                    }

                    // Pendant un enregistrement ou la transcription d'un fichier, on garde le minuteur
                    // d'inactivité à jour pour que le modèle ne soit jamais déchargé en pleine session.
                    let is_recording = app_handle_cloned
                        .try_state::<Arc<AudioRecordingManager>>()
                        .is_some_and(|a| a.is_recording());
                    if is_recording || manager_cloned.job_active() {
                        manager_cloned.touch_activity();
                        continue;
                    }

                    if let Some(limit_seconds) = timeout.to_seconds() {
                        let last = manager_cloned.last_activity.load(Ordering::Relaxed);
                        let now_ms = TranscriptionManager::now_ms();
                        let idle_ms = now_ms.saturating_sub(last);
                        let limit_ms = limit_seconds * 1000;

                        if idle_ms > limit_ms {
                            // inactif -> déchargement
                            if manager_cloned.is_model_loaded() {
                                let unload_start = std::time::Instant::now();
                                info!(
                                    "Model idle for {}s (limit: {}s), unloading",
                                    idle_ms / 1000,
                                    limit_seconds
                                );
                                match manager_cloned.unload_model() {
                                    Ok(()) => {
                                        let unload_duration = unload_start.elapsed();
                                        info!(
                                            "Model unloaded due to inactivity (took {}ms)",
                                            unload_duration.as_millis()
                                        );
                                    }
                                    Err(e) => {
                                        error!("Failed to unload idle model: {}", e);
                                    }
                                }
                            }
                        }
                    }
                }
                debug!("Idle watcher thread shutting down gracefully");
            });
            *manager.watcher_handle.lock().unwrap() = Some(handle);
        }

        Ok(manager)
    }

    pub fn is_model_loaded(&self) -> bool {
        // Un modèle transcribe-cpp reste chargé tant qu'il est occupé : un run par lot
        // ou un flux en cours ne passe donc jamais pour « déchargé ».
        self.engine.loaded().is_some()
    }

    /// Les changements d'accélérateur ne doivent pas perturber la transcription en cours. On
    /// marque le moteur en cache comme périmé ; le prochain chemin qui utilise le modèle le recharge
    /// avec les derniers réglages.
    pub fn reload_model_on_next_use(&self) {
        self.reload_model_on_next_use.store(true, Ordering::Release);
    }

    /// Un changement explicite d'accélérateur transcribe.cpp ou de périphérique GPU est la
    /// façon dont l'utilisateur réessaie le GPU : on oublie tous les échecs GPU passés,
    /// pour que le prochain chargement puisse utiliser (et lister) le GPU.
    pub fn retry_transcribe_gpu(&self, reason: &str) {
        self.engine.retry_gpu(reason);
    }

    /// Le moteur abandonne un modèle de lui-même quand son worker ne peut pas être
    /// relancé (ex. le fichier a disparu, ou il plante aussi sur CPU). On garde
    /// l'id du modèle chargé et l'interface en phase, pour que l'usage suivant recharge le modèle
    /// et dise pourquoi il ne peut pas.
    fn forget_model_if_engine_dropped(&self, model_id: &str, error: &str) {
        if self.engine.loaded().is_some() {
            return;
        }
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            if current_model.as_deref() != Some(model_id) {
                return;
            }
            *current_model = None;
        }
        warn!(
            "Transcription model '{}' is no longer loaded: {}",
            model_id, error
        );
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "unloaded".to_string(),
                model_id: None,
                model_name: None,
                error: Some(error.to_string()),
            },
        );
    }

    /// Vérifie atomiquement si un chargement de modèle est en cours et, sinon, en marque
    /// un comme démarré. Renvoie un [`LoadingGuard`] dont l'impl [`Drop`]
    /// effacera le drapeau et réveillera les attentes. Renvoie `None` si un chargement est déjà
    /// en cours.
    pub fn try_start_loading(&self) -> Option<LoadingGuard> {
        let mut is_loading = self.is_loading.lock().unwrap();
        if *is_loading {
            return None;
        }
        *is_loading = true;
        Some(LoadingGuard {
            is_loading: self.is_loading.clone(),
            loading_condvar: self.loading_condvar.clone(),
        })
    }

    /// Décharge le modèle. Rend la main une fois le worker transcribe-cpp sorti,
    /// ce qui libère toute sa mémoire (ex. avant la suppression de son fichier).
    pub fn unload_model(&self) -> Result<()> {
        let unload_start = std::time::Instant::now();
        debug!("Starting to unload model");
        self.begin_unload().wait();
        debug!(
            "Model unloaded manually (took {}ms)",
            unload_start.elapsed().as_millis()
        );
        Ok(())
    }

    /// Décharge le modèle sans attendre la sortie du worker transcribe-cpp,
    /// pour ne jamais bloquer l'appelant (ex. la boucle d'événements) derrière une
    /// transcription en cours. Le modèle passe aussitôt pour déchargé.
    pub fn request_unload(&self) {
        drop(self.begin_unload());
    }

    /// Tous les changements d'état d'un déchargement, faits maintenant sur le thread de l'appelant :
    /// une dictée démarrée juste après ne voit aucun modèle et le recharge, et
    /// son chargement est mis en file derrière ce déchargement, qui ne peut donc jamais
    /// l'affecter. Il ne reste qu'à attendre la sortie du worker.
    fn begin_unload(&self) -> Unloading {
        let unloading = self.engine.unload();
        self.language_detector.unload();
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            *current_model = None;
        }

        // Émet l'événement de déchargement
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "unloaded".to_string(),
                model_id: None,
                model_name: None,
                error: None,
            },
        );
        unloading
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    }

    /// Remet le minuteur d'inactivité à maintenant.
    fn touch_activity(&self) {
        self.last_activity.store(Self::now_ms(), Ordering::Relaxed);
    }

    /// Décharge le modèle immédiatement si le réglage est activé et que le modèle
    /// est chargé. N'attend jamais la sortie du worker : utilisable sans risque sur tout
    /// thread, boucle d'événements comprise.
    pub fn maybe_unload_immediately(&self, context: &str) {
        // Une tâche sur fichier garde le modèle pour ses tronçons restants ; elle décharge
        // elle-même le modèle quand elle se termine.
        if self.job_active() {
            return;
        }
        let settings = get_settings(&self.app_handle);
        if settings.model_unload_timeout == ModelUnloadTimeout::Immediately
            && self.is_model_loaded()
        {
            info!("Immediately unloading model after {}", context);
            self.request_unload();
        }
    }

    pub fn load_model(&self, model_id: &str) -> Result<()> {
        self.load_model_with_device(model_id, None)
    }

    /// Comme [`load_model`](Self::load_model), mais permet à un appelant d'imposer le
    /// périphérique de calcul pour ce seul chargement, par son index dans le registre des
    /// périphériques transcribe-cpp (l'index affiché par `--list-devices`). `None` garde le
    /// réglage d'accélérateur enregistré (qui peut valoir Auto). N'affecte que les modèles
    /// transcribe-cpp (famille whisper) ; la sélection n'est pas enregistrée.
    pub fn load_model_with_device(
        &self,
        model_id: &str,
        device_index: Option<usize>,
    ) -> Result<()> {
        let load_start = std::time::Instant::now();
        debug!("Starting to load model: {}", model_id);

        // Émet l'événement de début de chargement
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "loading_started".to_string(),
                model_id: Some(model_id.to_string()),
                model_name: None,
                error: None,
            },
        );

        let model_info = match self.model_manager.get_model_info(model_id) {
            Some(model_info) => model_info,
            None => {
                let error_msg = format!("Modèle introuvable : {model_id}");
                let _ = self.app_handle.emit(
                    "model-state-changed",
                    ModelStateEvent {
                        event_type: "loading_failed".to_string(),
                        model_id: Some(model_id.to_string()),
                        model_name: None,
                        error: Some(error_msg.clone()),
                    },
                );
                return Err(anyhow::anyhow!(error_msg));
            }
        };

        // Chaque échec après le début du chargement doit émettre un événement terminal, pour que
        // le front ne puisse jamais rester dans son état de chargement.
        let emit_loading_failed = |error_msg: &str| {
            let _ = self.app_handle.emit(
                "model-state-changed",
                ModelStateEvent {
                    event_type: "loading_failed".to_string(),
                    model_id: Some(model_id.to_string()),
                    model_name: Some(model_info.name.clone()),
                    error: Some(error_msg.to_string()),
                },
            );
        };

        if !model_info.is_downloaded {
            let error_msg = crate::voice::error_text::MODEL_NOT_DOWNLOADED;
            emit_loading_failed(error_msg);
            return Err(anyhow::anyhow!(error_msg));
        }

        let model_path = self
            .model_manager
            .get_model_path(model_id)
            .inspect_err(|error| emit_loading_failed(&error.to_string()))?;

        // On efface l'id avant le chargement : si le nouveau chargement échoue, le statut doit
        // indiquer « aucun modèle chargé », pas le modèle que le worker remplace.
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            *current_model = None;
        }

        // Le backend est choisi au chargement. Avec un
        // `device_index` explicite (l'option --device-index), on impose ce
        // périphérique enregistré ; sinon on relit la préférence
        // d'accélérateur enregistrée (pour qu'un changement d'accélérateur marqué pour
        // rechargement prenne effet ici). Le worker résout le sélecteur
        // en handle de périphérique, et rejette un index qui ne correspond pas à un
        // périphérique chargeable (un hôte sans accès GPU n'en liste aucun).
        let (backend, device) = match device_index {
            Some(index) => (Backend::Auto, DeviceSelector::Index(index)),
            None => {
                let settings = get_settings(&self.app_handle);
                let accelerator = settings.transcribe_accelerator;
                match resolve_gpu_device(accelerator, settings.transcribe_gpu_device.as_deref()) {
                    // Backend::Auto accepte un périphérique GPU exact.
                    Some(key) => (Backend::Auto, DeviceSelector::Key(key)),
                    // Sans périphérique exact valide, la sélection du backend
                    // gère l'ancien état GPU générique retiré et la garde
                    // CPU de l'hôte.
                    None => (select_transcribe_backend(accelerator), DeviceSelector::Auto),
                }
            }
        };
        let requested_device = format!("{:?}", device);
        let info = self
            .engine
            .load(LoadSpec {
                path: model_path.clone(),
                backend,
                device,
            })
            .map_err(|e| {
                // L'erreur du worker est celle de transcribe.cpp, en anglais : journalisée,
                // et remplacée à l'écran.
                error!("Failed to load model '{}': {}", model_id, e);
                let error_msg = crate::voice::error_text::ENGINE_LOAD_FAILED;
                emit_loading_failed(error_msg);
                anyhow::anyhow!(error_msg)
            })?;
        // Réconcilie les capacités annoncées par le registre avec celles,
        // réelles, du modèle chargé (métadonnées GGUF), pour que badges et filtrages
        // reflètent la vérité à l'exécution, pas la sonde d'avant téléchargement.
        // L'événement de fin de chargement ci-dessous déclenche le rafraîchissement du front.
        let caps = &info.capabilities;
        self.model_manager.set_runtime_capabilities(
            model_id,
            caps.supports_streaming,
            caps.supports_translate,
            caps.supports_language_detect,
            caps.languages.clone(),
        );
        // Le backend lié peut différer de la demande (ex. repli CPU
        // en Auto ou après un plantage GPU) ; on journalise ce qui a été chargé.
        info!(
            "Loaded transcribe-cpp model '{}' (requested {:?}, requested device {}, \
             bound backend '{}', bound device '{}', supports_streaming={}, \
             supports_translate={}, supports_language_detect={})",
            model_id,
            backend,
            requested_device,
            info.backend,
            info.device,
            caps.supports_streaming,
            caps.supports_translate,
            caps.supports_language_detect
        );

        // Met à jour l'ID du modèle actuel
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            *current_model = Some(model_id.to_string());
        }

        // Remet le minuteur d'inactivité à zéro pour que le surveillant ne décharge pas aussitôt un modèle qui vient d'être chargé
        self.touch_activity();

        // Émet l'événement de fin de chargement
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "loading_completed".to_string(),
                model_id: Some(model_id.to_string()),
                model_name: Some(model_info.name.clone()),
                error: None,
            },
        );
        // Seulement ce code : les autres avis de la source ne concernent pas le modèle.
        for source in [NoticeSource::Dictation, NoticeSource::Model] {
            for code in [NoticeCode::ModelLoadFailed, NoticeCode::NoModelSelected] {
                notices::clear_matching(&self.app_handle, source, Some(code));
            }
        }

        let load_duration = load_start.elapsed();
        debug!(
            "Successfully loaded transcription model: {} (took {}ms)",
            model_id,
            load_duration.as_millis()
        );
        Ok(())
    }

    /// Lance le chargement du modèle en arrière-plan, sauf s'il est chargé ou en
    /// chargement, et indique s'il l'a fait. Seule une dictée active
    /// `raise_notice` : les tâches sur fichier et les Réglages signalent leurs propres échecs.
    pub fn initiate_model_load(&self, raise_notice: bool) -> bool {
        let mut is_loading = self.is_loading.lock().unwrap();
        if *is_loading {
            return false;
        }

        let reload_pending = self.reload_model_on_next_use.load(Ordering::Acquire);
        if !reload_pending && self.is_model_loaded() {
            return false;
        }

        *is_loading = true;
        let self_clone = self.clone();
        thread::spawn(move || {
            if reload_pending {
                self_clone
                    .reload_model_on_next_use
                    .store(false, Ordering::Release);
            }
            let settings = get_settings(&self_clone.app_handle);
            if let Err(e) = self_clone.load_model(&settings.selected_model) {
                error!("Failed to load model {}: {}", settings.selected_model, e);
                if raise_notice {
                    self_clone.raise_model_load_failed(&settings.selected_model, &e);
                }
            }
            let mut is_loading = self_clone.is_loading.lock().unwrap();
            *is_loading = false;
            self_clone.loading_condvar.notify_all();
        });
        true
    }

    /// Prend fin au prochain chargement d'un modèle.
    pub fn model_load_notice(
        &self,
        model_id: &str,
        error: &anyhow::Error,
        source: NoticeSource,
    ) -> Notice {
        let detail = match self.model_manager.get_model_info(model_id) {
            Some(model) => format!("{} : {error}", model.name),
            None => error.to_string(),
        };
        Notice::new(NoticeCode::ModelLoadFailed, source).with_detail(detail)
    }

    pub fn raise_model_load_failed(&self, model_id: &str, error: &anyhow::Error) {
        let notice = self.model_load_notice(model_id, error, NoticeSource::Dictation);
        self.raise_dictation_notice(notice);
    }

    /// La sélection est vide (ses fichiers avaient disparu au démarrage) : il n'y a donc
    /// rien à charger. Prend fin au prochain chargement d'un modèle.
    pub fn raise_no_model_selected(&self) {
        self.raise_dictation_notice(Notice::new(
            NoticeCode::NoModelSelected,
            NoticeSource::Dictation,
        ));
    }

    fn raise_dictation_notice(&self, notice: Notice) {
        // Un enregistrement en cours garde l'overlay ; sa transcription échoue
        // ensuite et le signale elle-même.
        if overlay::is_session_showing() {
            notices::raise_without_overlay(&self.app_handle, notice);
        } else {
            notices::raise(&self.app_handle, notice);
        }
    }

    pub fn get_current_model(&self) -> Option<String> {
        let current_model = self.current_model_id.lock().unwrap();
        current_model.clone()
    }

    /// Le backend de calcul auquel est lié le moteur actuellement chargé, pour le
    /// diagnostic (ex. confirmer que `--device-index` s'est bien lié à un GPU au lieu
    /// de se rabattre sur CPU/auto) ; `None` quand aucun modèle n'est chargé.
    pub fn current_backend(&self) -> Option<String> {
        self.engine.loaded().map(|info| info.backend)
    }

    /// Indique si une tâche sur fichier est en file ou en cours, ce qui retient le modèle.
    pub fn job_active(&self) -> bool {
        self.job_active.load(Ordering::Acquire)
    }

    pub fn set_job_active(&self, active: bool) {
        self.job_active.store(active, Ordering::Release);
    }

    /// Refuse un changement de modèle, un déchargement ou une suppression tant qu'une tâche sur
    /// fichier retient le modèle.
    pub fn ensure_model_unlocked(&self) -> std::result::Result<(), String> {
        if self.job_active() {
            return Err(
                "Attends la fin de la transcription du fichier pour changer de modèle.".to_string(),
            );
        }
        Ok(())
    }

    /// Indique si un run de streaming en direct est actuellement en vol.
    pub fn is_streaming(&self) -> bool {
        self.stream_active.load(Ordering::Acquire)
    }

    /// Handle partagé vers le routeur de flux, utilisé par l'enregistreur audio pour injecter
    /// les trames en temps réel sans passer par l'état Tauri à chaque trame.
    pub fn stream_router(&self) -> Arc<StreamRouter> {
        Arc::clone(&self.router)
    }

    /// Démarre le décodage en direct d'un enregistrement sur la session du moteur retenu. Les
    /// trames audio poussées via [`StreamRouter::feed`] (capturées directement par
    /// l'enregistreur audio) sont diffusées en streaming, avec un texte d'aperçu émis vers l'overlay
    /// en [`StreamTextEvent`], ou coupées en tronçons d'audio long décodés au fil de
    /// l'enregistrement ; [`policy::live_decode`] choisit lequel.
    ///
    /// Non bloquant : lance un worker qui attend la fin de tout chargement de modèle en cours,
    /// puis démarre le décodage en direct que demande le modèle chargé. Sans modèle, le
    /// worker reste inactif jusqu'au finalize/cancel et renvoie `None` pour que l'appelant
    /// se rabatte sur la transcription par lot. Les trames envoyées avant le début du décodage
    /// s'accumulent dans le canal et ne sont pas perdues.
    pub fn start_stream(&self) {
        if self.router.is_open() || self.active_stream_worker.load(Ordering::Acquire) != 0 {
            warn!("start_stream called while a stream worker is already active");
            return;
        }
        let worker_id = self.next_stream_worker_id.fetch_add(1, Ordering::Relaxed);
        if self
            .active_stream_worker
            .compare_exchange(0, worker_id, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            warn!("start_stream lost a race with another stream worker");
            return;
        }
        let (rx, cancelled) = self.router.open();
        self.stream_active.store(false, Ordering::Release);

        let manager = self.clone();
        thread::spawn(move || manager.run_stream_worker(rx, cancelled, worker_id));
    }

    fn run_stream_worker(
        &self,
        rx: mpsc::Receiver<StreamCmd>,
        cancelled: Arc<AtomicBool>,
        worker_id: u64,
    ) {
        let _worker = StreamWorkerGuard {
            worker_id,
            active_stream_worker: Arc::clone(&self.active_stream_worker),
            stream_active: Arc::clone(&self.stream_active),
        };

        // Attend la fin de tout chargement de modèle en cours (start_stream est en course avec le
        // chargement en arrière-plan lancé au début de l'enregistrement).
        {
            let mut is_loading = self.is_loading.lock().unwrap();
            while *is_loading {
                is_loading = self.loading_condvar.wait(is_loading).unwrap();
            }
        }

        let model_id = self.get_current_model().unwrap_or_default();

        // Le modèle chargé (pas la copie de ModelManager) fait foi
        // pour les capacités du chemin d'exécution.
        let Some(info) = self.engine.loaded() else {
            info!(
                "Live preview: model '{}' is not a loaded transcribe-cpp model; \
                 streaming is unavailable, using batch transcription",
                model_id
            );
            self.router.clear();
            drain_until_finalize(rx);
            return;
        };
        let caps = &info.capabilities;
        info!(
            "Live preview: model '{}' arch='{}' variant='{}' supports_streaming={} \
             supports_translate={} languages={:?}",
            model_id,
            info.arch,
            info.variant,
            caps.supports_streaming,
            caps.supports_translate,
            caps.languages,
        );
        let mode = live_decode(
            ModelTraits::of(&info),
            get_settings(&self.app_handle).long_form_chunking,
        );
        let Some(mut session) = LiveSession::begin(self, mode, &info, &model_id) else {
            // Rien à décoder en direct : l'enregistrement est transcrit par lot.
            self.router.clear();
            drain_until_finalize(rx);
            return;
        };
        self.touch_activity();

        while let Ok(cmd) = rx.recv() {
            match cmd {
                StreamCmd::Feed(pcm) => {
                    // L'audio en file devant une annulation est jeté, pas décodé.
                    if cancelled.load(Ordering::Acquire) {
                        continue;
                    }
                    self.touch_activity();
                    session.feed(pcm);
                }
                StreamCmd::Finalize { reply, samples } => {
                    let _ = reply.send(session.finish(samples));
                    return;
                }
                // Lâcher la session réinitialise le flux du worker.
                StreamCmd::Cancel => return,
            }
        }
        // Le canal s'est fermé sans finalize/cancel ; lâcher la session
        // réinitialise le flux du worker. `_worker` est lâché ensuite, ce qui efface les drapeaux
        // de ce worker.
    }

    /// Vide le décodage en direct (un flux, ou des tronçons décodés pendant l'enregistrement)
    /// et renvoie ce qu'il a produit. `recorded_samples` est la longueur de
    /// l'enregistrement entier : un décodage par tronçons qui en a vu moins ne renvoie aucun résultat.
    ///
    /// `Ok(None)` signifie qu'aucun résultat en direct utilisable n'existe et que l'appelant doit
    /// se rabattre sur la transcription par lot. `Err` signifie que la transcription a été
    /// annulée. Pas de délai ici : attendre derrière un chargement de modèle est une
    /// place dans la file, pas un échec (#1841), et le moteur borne lui-même le
    /// finalize selon l'audio qu'il lui reste à décoder.
    fn finalize_live(&self, recorded_samples: usize) -> Result<Option<RunOutcome>> {
        let Some(route) = self.router.take() else {
            return Ok(None);
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        let finalize = StreamCmd::Finalize {
            reply: reply_tx,
            samples: recorded_samples,
        };
        if route.tx.send(finalize).is_err() {
            return Ok(None);
        }
        match reply_rx.recv() {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(e)) => Err(engine_error(e)),
            Err(_) => Ok(None),
        }
    }

    /// Abandonne tout décodage en direct sans produire de texte (ex. sur annulation). Un
    /// tronçon déjà en décodage se termine ; l'audio en file derrière lui est jeté.
    pub fn cancel_stream(&self) {
        if let Some(route) = self.router.take() {
            route.cancelled.store(true, Ordering::Release);
            let _ = route.tx.send(StreamCmd::Cancel);
        }
        self.stream_active.store(false, Ordering::Release);
    }

    /// Arrête la transcription en cours (un run par lot ou le finalize d'un flux),
    /// et tout ce qui attend derrière en file, sur annulation explicite de l'utilisateur. Le worker
    /// qui la fait est arrêté ; le modèle reste chargé et l'usage suivant lance un nouveau
    /// worker pour lui.
    pub fn cancel_transcription(&self) {
        self.engine.cancel();
    }

    /// Émet un événement de phase de travail vers l'overlay du streaming (indicateur + libellé).
    pub fn emit_stream_working(&self, kind: StreamWorkKind) {
        let _ = StreamPhaseEvent {
            phase: StreamPhase::Working,
            kind: Some(kind),
        }
        .emit(&self.app_handle);
    }

    /// Transcrit un extrait entier par lot : une entrée d'historique retranscrite, ou
    /// un fichier venu de la CLI.
    pub fn transcribe(&self, audio: Vec<f32>) -> Result<String> {
        Ok(self.complete(Instant::now(), audio, None)?.text)
    }

    /// Transcrit un enregistrement terminé : ce qu'a produit son décodage en direct, ou un
    /// run par lot sur tout l'enregistrement quand il n'y a pas de résultat en direct.
    pub fn transcribe_recording(&self, samples: Vec<f32>) -> Result<Transcription> {
        let started = Instant::now();
        let live = self.finalize_live(samples.len())?;
        self.complete(started, samples, live)
    }

    /// Le texte final d'une transcription, issu de son résultat en direct ou sinon d'un
    /// run par lot sur `audio`. Toute transcription se termine ici.
    fn complete(
        &self,
        started: Instant,
        audio: Vec<f32>,
        live: Option<RunOutcome>,
    ) -> Result<Transcription> {
        #[cfg(debug_assertions)]
        if std::env::var("VOICE_FORCE_TRANSCRIPTION_FAILURE").is_ok() {
            return Err(anyhow::anyhow!(
                "Simulated transcription failure (VOICE_FORCE_TRANSCRIPTION_FAILURE)"
            ));
        }

        let audio_len = audio.len();
        debug!("Audio vector length: {}", audio_len);
        if audio.is_empty() {
            debug!("Empty audio vector");
            self.maybe_unload_immediately("empty audio");
            return Ok(Transcription {
                text: String::new(),
                language: None,
            });
        }

        let outcome = match live {
            Some(outcome) => outcome,
            None => self.decode_batch(audio)?,
        };
        let settings = get_settings(&self.app_handle);
        let language = outcome
            .setup
            .spoken_language(outcome.model_detected_language.as_deref());
        let final_result = finish_text(outcome, &settings);

        let translation_note = if settings.translate_to_english {
            " (translated)"
        } else {
            ""
        };
        // Facteur temps réel. Le PCM d'entrée est en 16 kHz mono : la durée audio en secondes
        // vaut donc samples / 16000. `speedup` vaut audio_secs / elapsed_secs : par exemple 4.00x
        // signifie une transcription 4 fois plus rapide que le temps réel
        let elapsed_secs = started.elapsed().as_secs_f64();
        let audio_secs = audio_len as f64 / 16_000.0;
        let speedup = real_time_factor(audio_secs, elapsed_secs);
        info!(
            "Transcription completed in {:.2}s for {:.2}s of audio ({:.2}x real-time){}",
            elapsed_secs, audio_secs, speedup, translation_note
        );

        if final_result.is_empty() {
            info!("Transcription result is empty");
        } else {
            info!(
                "Transcription result: {}",
                crate::utils::redact_text(&final_result)
            );
        }

        self.maybe_unload_immediately("transcription");

        Ok(Transcription {
            text: final_result,
            language: Some(language),
        })
    }

    /// Décode un extrait entier avec le modèle chargé, en le chargeant d'abord si un
    /// chargement est en cours.
    fn decode_batch(&self, audio: Vec<f32>) -> Result<RunOutcome> {
        // Une annulation à partir d'ici (y compris pendant l'attente du chargement du modèle ou
        // la planification des tronçons) arrête chaque run de cette transcription.
        let mark = self.engine.cancel_mark();
        self.touch_activity();
        let batch = self.batch_context(&audio)?;
        self.transcribe_cpp(mark, batch, audio)
    }

    /// Attend la fin de tout chargement de modèle, puis lit ce avec quoi tourne une transcription
    /// par lot de `audio` : le modèle chargé, les réglages et la langue
    /// résolue pour lui.
    fn batch_context(&self, audio: &[f32]) -> Result<BatchContext> {
        {
            let mut is_loading = self.is_loading.lock().unwrap();
            while *is_loading {
                is_loading = self.loading_condvar.wait(is_loading).unwrap();
            }
        }
        let Some(info) = self.engine.loaded() else {
            return Err(anyhow::anyhow!(crate::voice::error_text::MODEL_NOT_LOADED));
        };

        let settings = get_settings(&self.app_handle);
        // Valide par rapport au modèle réellement chargé (qui peut différer
        // de settings.selected_model quand un appelant a chargé un modèle précis,
        // ex. le --model du chemin --transcribe-file), pas par rapport à la sélection
        // enregistrée.
        let active_model = self
            .get_current_model()
            .unwrap_or_else(|| settings.selected_model.clone());
        let plan = self.language_plan(&settings, &active_model, &info);
        let setup = self.setup_for(&info, &settings, &plan, audio);
        Ok(BatchContext {
            info,
            settings,
            active_model,
            setup,
        })
    }

    /// Comment une transcription avec `model_id` choisit sa langue, décidé avant
    /// tout audio. Recalculé à chaque fois et jamais réécrit dans les
    /// réglages, pour que l'intention enregistrée survive à un aller-retour entre modèles.
    fn language_plan(&self, settings: &AppSettings, model_id: &str, info: &LoadedInfo) -> Plan {
        let model = self.model_manager.get_model_info(model_id);
        crate::language_detection::plan_for(
            settings,
            model.as_ref(),
            info.capabilities.supports_streaming,
        )
    }

    /// Résout `plan` avec l'`audio` de la transcription en configuration de run
    /// utilisée par chacun de ses runs. La détection ne tourne que pour un plan de détection.
    fn setup_for(
        &self,
        info: &LoadedInfo,
        settings: &AppSettings,
        plan: &Plan,
        audio: &[f32],
    ) -> RunSetup {
        // Pas de passe VAD quand le détecteur n'est pas là pour exploiter la parole.
        let speech = if !plan.detects() {
            Some(Vec::new())
        } else if self.model_manager.language_detector_path().is_some() {
            Some(self.detection_speech(settings, audio))
        } else {
            None
        };
        let language = plan.decide(speech.as_deref(), |speech, allowed| {
            let path = self
                .model_manager
                .language_detector_path()
                .ok_or(IdentifyError::Missing)?;
            self.language_detector
                .identify(&path, speech, allowed)
                .map_err(IdentifyError::Failed)
        });
        info!(
            "Transcription language: {} ({:?})",
            language.intent(),
            language.source
        );
        run_setup(info, settings, language)
    }

    /// La première fenêtre de parole dans `audio` : le silence est toujours retiré d'abord par
    /// le VAD, quoi qu'indique `vad_enabled`, si bien que la fenêtre n'est que de la parole.
    fn detection_speech(&self, settings: &AppSettings, audio: &[f32]) -> Vec<f32> {
        create_smoothed_detector(settings.vad_backend, &self.app_handle)
            .and_then(|mut vad| {
                speech_head(
                    &mut vad,
                    audio,
                    settings.language_detection_window_samples(),
                )
            })
            .unwrap_or_else(|e| {
                warn!("Language detection: VAD failed: {e:#}");
                Vec::new()
            })
    }

    fn transcribe_cpp(
        &self,
        mark: CancelMark,
        batch: BatchContext,
        audio: Vec<f32>,
    ) -> Result<RunOutcome> {
        let BatchContext {
            info,
            settings,
            active_model,
            setup,
        } = batch;
        // `mark` couvre chaque tronçon : une annulation entre deux arrête le reste.
        // Un tronçon en échec fait échouer toute la transcription.
        let (transcripts, setup) =
            match batch_decode(ModelTraits::of(&info), settings.long_form_chunking) {
                BatchDecode::Chunked => ChunkedDecode::decode_clip(
                    self,
                    mark,
                    ChunkSetup::Ready(Box::new(setup)),
                    audio,
                    &active_model,
                    settings.vad_backend,
                )
                .map_err(engine_error)?,
                BatchDecode::Whole => {
                    let transcript = self
                        .run_batch(mark, audio, &setup.run_options, &active_model)
                        .map_err(engine_error)?;
                    (vec![transcript], setup)
                }
            };
        let (text, model_detected_language) = join_chunks(transcripts);
        Ok(RunOutcome {
            setup,
            text,
            model_detected_language,
        })
    }

    /// Un run par lot d'une transcription commencée à `mark`, pour qu'une annulation
    /// depuis ce moment l'arrête. Empêche le surveillant d'inactivité de décharger le modèle
    /// entre les runs d'une transcription par tronçons.
    fn run_batch(
        &self,
        mark: CancelMark,
        pcm: Vec<f32>,
        run_options: &RunOptions,
        active_model: &str,
    ) -> Result<Transcript, EngineError> {
        self.touch_activity();
        self.engine
            .transcribe_since(mark, pcm, run_options.clone())
            .inspect_err(|e| {
                if !matches!(e, EngineError::Cancelled) {
                    self.forget_model_if_engine_dropped(active_model, &e.to_string());
                }
            })
            .map(|mut transcript| {
                if echoes_vocabulary(&transcript.text, &run_options.vocabulary) {
                    info!("The model returned the custom words, not speech; dropping them");
                    transcript.text.clear();
                }
                transcript
            })
    }
}

/// Ce avec quoi tourne une transcription par lot, lu une fois avant son premier run.
struct BatchContext {
    info: LoadedInfo,
    settings: AppSettings,
    active_model: String,
    setup: RunSetup,
}

/// Une transcription terminée.
pub struct Transcription {
    pub text: String,
    /// La langue dans laquelle elle a tourné et comment elle a été choisie ; `None` quand il n'y
    /// avait pas d'audio à traiter.
    pub language: Option<LanguageDecision>,
}

/// Ce qu'une transcription a décodé (en direct ou par lot), avec la configuration de ses
/// runs, que le post-traitement doit connaître.
struct RunOutcome {
    setup: RunSetup,
    text: String,
    /// La langue que le modèle a lui-même détectée, s'il en a signalé une.
    model_detected_language: Option<String>,
}

/// Le texte final d'une transcription : sa langue de sortie résolue, puis
/// post-traité.
fn finish_text(outcome: RunOutcome, settings: &AppSettings) -> String {
    let RunOutcome {
        setup,
        text,
        model_detected_language,
    } = outcome;
    let output_language = setup.output_language(settings, model_detected_language);
    debug!("Output language evidence: {:?}", output_language);
    // Pas de correction approximative si le modèle a déjà reçu les mots personnalisés.
    post_process_transcription_text(
        text,
        settings,
        setup.custom_words_prompted(),
        &output_language,
        &setup.languages,
    )
}

/// Comment chaque run d'une transcription (chaque tronçon, ou un extrait entier) est
/// configuré sur le modèle chargé, et ce que le post-traitement doit savoir.
struct RunSetup {
    run_options: RunOptions,
    /// La langue qu'utilise chaque run, et comment elle a été choisie.
    language: LanguageDecision,
    languages: Vec<String>,
    applied_language_hint: Option<String>,
    output_was_translated: bool,
}

impl RunSetup {
    /// Les mots personnalisés sont allés au modèle comme vocabulaire ; pas de correction approximative.
    fn custom_words_prompted(&self) -> bool {
        !self.run_options.vocabulary.is_empty()
    }

    /// La langue des runs. Quand le modèle a décidé, la langue
    /// qu'il a signalée (le cas échéant).
    fn spoken_language(&self, model_detected_language: Option<&str>) -> LanguageDecision {
        let mut decision = self.language.clone();
        if decision.language.is_none() {
            decision.language = model_detected_language
                .filter(|language| !language.is_empty() && *language != "auto")
                .map(str::to_string);
        }
        decision
    }

    /// Ce que l'on sait de la langue de sortie, compte tenu de la détection propre
    /// du modèle quand il en a signalé une.
    fn output_language(
        &self,
        settings: &AppSettings,
        model_detected_language: Option<String>,
    ) -> OutputLanguageEvidence {
        with_model_detected_language(
            resolve_output_language_evidence(
                settings,
                self.applied_language_hint.as_deref(),
                self.language.source == LanguageSource::Detected,
                &self.languages,
                self.output_was_translated,
            ),
            model_detected_language,
        )
    }
}

/// Les capacités en direct du modèle chargé (lectures peu coûteuses des métadonnées GGUF) font
/// foi, pas la copie de ModelManager ; la traduction est conditionnée à ce que le
/// modèle annonce.
fn run_setup(info: &LoadedInfo, settings: &AppSettings, language: LanguageDecision) -> RunSetup {
    let model_supports_translate = info.capabilities.supports_translate;
    let languages = info.capabilities.languages.clone();
    debug!(
        "transcribe-cpp model '{}' on '{}': initial_prompt={}, vocabulary={}, translate={}, languages={:?}",
        settings.selected_model,
        info.backend,
        info.supports_initial_prompt,
        info.supports_vocabulary,
        model_supports_translate,
        languages
    );

    let run_plan = transcribe_cpp_run_plan(
        settings.translate_to_english,
        language.intent(),
        &languages,
        model_supports_translate,
    );
    let output_was_translated = run_plan.target_language.as_deref() == Some("en");
    let applied_language_hint = run_plan.language.clone();
    if applied_language_hint.is_none()
        && matches!(
            language.source,
            LanguageSource::Detected | LanguageSource::Fallback
        )
    {
        if let Some(chosen) = &language.language {
            warn!(
                "Language '{}' isn't one the loaded model advertises ({:?}); it runs without a language",
                chosen, languages
            );
        }
    }
    // Le modèle n'a pas reçu de langue : on enregistre donc celle qu'il signale.
    let language = if applied_language_hint.is_none() && language.language.is_some() {
        LanguageDecision {
            language: None,
            source: LanguageSource::Model,
        }
    } else {
        language
    };

    let run_options = RunOptions {
        task: run_plan.task,
        language: run_plan.language,
        target_language: run_plan.target_language,
        vocabulary: vocabulary_for_model(info.supports_vocabulary, &settings.custom_words),
        ..Default::default()
    };

    debug!(
        "transcribe-cpp run: task={:?}, language={:?}, vocabulary_terms={}",
        run_options.task,
        run_options.language,
        run_options.vocabulary.len()
    );

    RunSetup {
        run_options,
        language,
        languages,
        applied_language_hint,
        output_was_translated,
    }
}

/// L'erreur d'un run par lot : une annulation reste reconnaissable comme telle.
fn engine_error(e: EngineError) -> anyhow::Error {
    match e {
        EngineError::Cancelled => EngineError::Cancelled.into(),
        e => {
            // L'erreur de transcribe.cpp est destinée au log ; l'avis est rédigé en français.
            error!("transcribe-cpp transcription failed: {}", e);
            anyhow::anyhow!(crate::voice::error_text::ENGINE_FAILED)
        }
    }
}

/// Le texte d'une transcription à partir de ses tronçons, dans l'ordre, et la langue détectée
/// par le modèle (LID audio de Whisper, en mode auto seulement ; `None` quand une
/// indication de langue a été passée). Des tronçons en désaccord la laissent inconnue. Une
/// transcription unique passe telle quelle.
fn join_chunks(transcripts: Vec<Transcript>) -> (String, Option<String>) {
    let language = agreed_language(&transcripts);
    let text = match <[Transcript; 1]>::try_from(transcripts) {
        Ok([one]) => one.text,
        Err(many) => {
            chunking::join_transcripts(&many.iter().map(|t| t.text.as_str()).collect::<Vec<_>>())
        }
    };
    (text, language)
}

/// La langue signalée par le modèle de chaque tronçon, si tous sont d'accord.
fn agreed_language(transcripts: &[Transcript]) -> Option<String> {
    let mut detected = transcripts.iter().map(|t| t.language.clone());
    detected
        .next()
        .flatten()
        .filter(|first| detected.all(|language| language.as_ref() == Some(first)))
}

fn emit_stream_text(app_handle: &AppHandle, committed: &str, tentative: &str) {
    let _ = StreamTextEvent {
        committed: committed.to_string(),
        tentative: tentative.to_string(),
    }
    .emit(app_handle);
}

fn lock_perf(perf: &Mutex<StreamPerf>) -> MutexGuard<'_, StreamPerf> {
    perf.lock().unwrap_or_else(|e| e.into_inner())
}

struct StreamPerf {
    feed_count: u64,
    emit_count: u64,
    streamed_samples: u64,
    stream_compute_elapsed: Duration,
    last_log: Instant,
    latest_revision: i32,
    latest_input_received_ms: i64,
    latest_audio_committed_ms: i64,
    latest_buffered_ms: i64,
}

impl StreamPerf {
    fn new() -> Self {
        Self {
            feed_count: 0,
            emit_count: 0,
            streamed_samples: 0,
            stream_compute_elapsed: Duration::ZERO,
            last_log: Instant::now(),
            latest_revision: 0,
            latest_input_received_ms: 0,
            latest_audio_committed_ms: 0,
            latest_buffered_ms: 0,
        }
    }

    fn record_feed(&mut self, samples: usize) {
        self.feed_count += 1;
        self.streamed_samples += samples as u64;
    }

    fn record_compute(&mut self, elapsed: Duration) {
        self.stream_compute_elapsed += elapsed;
    }

    fn record_update(&mut self, update: &transcribe_cpp::StreamUpdate) {
        self.latest_revision = update.revision;
        self.latest_input_received_ms = update.input_received_ms;
        self.latest_audio_committed_ms = update.audio_committed_ms;
        self.latest_buffered_ms = update.buffered_ms;
    }

    fn record_emit(&mut self) {
        self.emit_count += 1;
    }

    fn maybe_log(&mut self) {
        if self.last_log.elapsed() < STREAM_PERF_LOG_INTERVAL {
            return;
        }

        let audio_secs = self.audio_secs();
        let compute_secs = self.compute_secs();
        debug!(
            "Live preview perf: {:.2}s streamed audio, {:.2}s model compute ({:.2}x real-time), \
             input_received={:.2}s, committed_audio={:.2}s, buffered={}ms, revision={}, \
             {} frames fed, {} updates emitted",
            audio_secs,
            compute_secs,
            real_time_factor(audio_secs, compute_secs),
            self.latest_input_received_ms as f64 / 1000.0,
            self.latest_audio_committed_ms as f64 / 1000.0,
            self.latest_buffered_ms,
            self.latest_revision,
            self.feed_count,
            self.emit_count,
        );
        self.last_log = Instant::now();
    }

    fn log_finalized(&self, chars: usize) {
        let audio_secs = self.audio_secs();
        let compute_secs = self.compute_secs();
        info!(
            "Live preview finalized in {:.2}s model compute for {:.2}s streamed audio ({:.2}x real-time): \
             input_received={:.2}s, committed_audio={:.2}s, buffered={}ms, revision={}, \
             {} frames fed, {} updates emitted, {} chars",
            compute_secs,
            audio_secs,
            real_time_factor(audio_secs, compute_secs),
            self.latest_input_received_ms as f64 / 1000.0,
            self.latest_audio_committed_ms as f64 / 1000.0,
            self.latest_buffered_ms,
            self.latest_revision,
            self.feed_count,
            self.emit_count,
            chars
        );
    }

    fn audio_secs(&self) -> f64 {
        self.streamed_samples as f64 / 16_000.0
    }

    fn compute_secs(&self) -> f64 {
        self.stream_compute_elapsed.as_secs_f64()
    }
}

fn real_time_factor(audio_secs: f64, compute_secs: f64) -> f64 {
    if compute_secs > 0.0 {
        audio_secs / compute_secs
    } else {
        0.0
    }
}

/// Détermine avec quelle certitude l'app connaît la langue du texte produit par un
/// run de transcription. La langue de l'interface ne fait volontairement pas partie de cette
/// décision.
fn resolve_output_language_evidence(
    settings: &AppSettings,
    applied_language_hint: Option<&str>,
    detected: bool,
    supported_languages: &[String],
    translated_to_english: bool,
) -> OutputLanguageEvidence {
    if translated_to_english {
        return OutputLanguageEvidence::TranslatedToEnglish;
    }

    // L'intention de langue enregistrée n'est un indice que si ce run précis du moteur
    // a réellement reçu l'indication. Certains moteurs multilingues (notamment Parakeet
    // V3) détectent toujours eux-mêmes et ignorent le choix de l'app ; transcribe-cpp
    // abandonne aussi une indication demandée quand le modèle chargé ne l'annonce pas.
    if let Some(language) = applied_language_hint.filter(|lang| !lang.is_empty() && *lang != "auto")
    {
        if detected {
            return OutputLanguageEvidence::Detected(language.to_string());
        }
        if settings.selected_language != "auto"
            && crate::managers::model::canonical_language_code(&settings.selected_language)
                == crate::managers::model::canonical_language_code(language)
        {
            return OutputLanguageEvidence::UserSelected(language.to_string());
        }

        // Le moteur a peut-être exigé un repli concret alors même que la
        // langue enregistrée de l'utilisateur était auto ou non prise en charge.
        return OutputLanguageEvidence::ModelConstrained(language.to_string());
    }

    // Un modèle monolingue a une langue de sortie connue sans avoir besoin d'une
    // indication de langue sélectionnable.
    if let [language] = supported_languages {
        return OutputLanguageEvidence::ModelConstrained(language.clone());
    }

    OutputLanguageEvidence::Unknown
}

/// Renforce [`OutputLanguageEvidence::Unknown`] avec la langue que le modèle
/// a lui-même détectée pendant le run (LID audio, ex. Whisper en mode
/// auto). Un indice plus fort résolu avant le run n'est jamais écrasé.
fn with_model_detected_language(
    evidence: OutputLanguageEvidence,
    detected: Option<String>,
) -> OutputLanguageEvidence {
    match (evidence, detected) {
        (OutputLanguageEvidence::Unknown, Some(language))
            if !language.is_empty() && language != "auto" =>
        {
            OutputLanguageEvidence::ModelDetected(language)
        }
        (evidence, _) => evidence,
    }
}

/// Mots personnalisés pour l'emplacement `vocabulary` de transcribe-cpp, par ordre de priorité.
/// Vide pour les modèles sans Feature::Vocabulary, qui émettraient un avertissement à chaque run
/// et s'appuient plutôt sur la correction approximative.
fn vocabulary_for_model(supports_vocabulary: bool, custom_words: &[String]) -> Vec<String> {
    if supports_vocabulary {
        custom_words.to_vec()
    } else {
        Vec::new()
    }
}

/// Indique si `text` est la relecture des mots personnalisés au lieu d'une transcription. Un
/// modèle qui les reçoit comme prompt peut répondre à un audio sans parole en
/// répétant la liste, ou sa fin, dans l'ordre.
fn echoes_vocabulary(text: &str, vocabulary: &[String]) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let said = words(text);
    // Parcourt le texte une fois, en cherchant les mots personnalisés dans l'ordre de la liste.
    let (mut at, mut found, mut covered) = (0, 0, 0);
    for term in vocabulary.iter().map(|term| words(term)) {
        if term.is_empty() {
            continue;
        }
        if let Some(offset) = said[at..].windows(term.len()).position(|w| w == term) {
            at += offset + term.len();
            found += 1;
            covered += term.len();
        }
    }
    // Une phrase qui utilise quelques mots personnalisés est de la parole. Trois ou plus
    // d'entre eux dans l'ordre de la liste, avec presque rien d'autre, c'est la liste.
    found >= 3 && covered * 4 >= said.len() * 3
}

struct TranscribeCppRunPlan {
    task: Task,
    language: Option<String>,
    target_language: Option<String>,
}

/// Construit les options de langue et de tâche transcribe-cpp partagées par les chemins
/// par lot et de streaming en direct.
fn transcribe_cpp_run_plan(
    translate_to_english: bool,
    effective_language: &str,
    model_languages: &[String],
    model_supports_translate: bool,
) -> TranscribeCppRunPlan {
    let requested_language = match effective_language {
        "auto" => None,
        other => Some(other.to_string()),
    };
    // Ne passer qu'une langue que le modèle chargé annonce réellement (selon
    // capabilities().languages) ; sinon détection automatique plutôt qu'un échec avec
    // UNSUPPORTED_LANGUAGE. Les modèles indépendants de la langue signalent une liste vide, et
    // restent donc toujours en auto.
    let language = requested_language.filter(|lang| model_languages.iter().any(|l| l == lang));
    let (task, target_language) = cpp_translation_task(
        translate_to_english,
        model_supports_translate,
        language.as_deref(),
    );

    TranscribeCppRunPlan {
        task,
        language,
        target_language,
    }
}

fn post_process_transcription_text(
    raw: String,
    settings: &AppSettings,
    custom_words_already_prompted: bool,
    output_language: &OutputLanguageEvidence,
    supported_languages: &[String],
) -> String {
    fail_open_text_transform(raw, |raw| {
        // Indice de langue de dernier recours : détection, filtrée par la confiance, à partir du
        // texte transcrit lui-même, limitée aux langues du modèle. Consultée seulement
        // quand elle peut changer le résultat (mots de remplissage intégrés filtrés).
        let output_language = match output_language {
            OutputLanguageEvidence::Unknown
                if settings.filler_word_removal_enabled
                    && settings.custom_filler_words.is_none() =>
            {
                match detect_output_language(&raw, supported_languages) {
                    Some(language) => {
                        debug!("Text-based language detection resolved '{}'", language);
                        OutputLanguageEvidence::TextDetected(language)
                    }
                    None => OutputLanguageEvidence::Unknown,
                }
            }
            other => other.clone(),
        };

        // Convertit l'écriture avant les mots personnalisés, pour qu'ils correspondent dans l'écriture
        // qu'utilise l'utilisateur. Décidé d'après le texte, car un mélange mandarin/anglais
        // est souvent détecté comme de l'anglais ; le japonais n'est jamais réécrit.
        let raw = match chinese_variety_for_text(&raw, &output_language) {
            Some(variety) => convert_chinese_script(&raw, variety, settings.chinese_script),
            None => raw,
        };

        let corrected = if !settings.custom_words.is_empty() && !custom_words_already_prompted {
            apply_custom_words(
                &raw,
                &settings.custom_words,
                settings.word_correction_threshold,
            )
        } else {
            raw
        };

        let without_fillers = remove_filler_words(
            &corrected,
            &output_language,
            &settings.custom_filler_words,
            settings.filler_word_removal_enabled,
        );

        let text = normalize_transcription_output(&without_fillers);
        // Les extraits courts et sans mots reviennent souvent sous la forme de "." ou "?" seuls.
        if text.chars().any(char::is_alphanumeric) {
            text
        } else {
            String::new()
        }
    })
}

/// Convertit le texte d'aperçu en direct vers l'écriture chinoise configurée au fil du
/// streaming, selon la même règle que le collage final, pour que les deux concordent.
struct PreviewScript {
    script: ChineseScript,
    output_language: OutputLanguageEvidence,
}

impl PreviewScript {
    fn new(script: ChineseScript, output_language: &OutputLanguageEvidence) -> Self {
        Self {
            script,
            output_language: output_language.clone(),
        }
    }

    /// Convertit le texte brut validé/provisoire du modèle. Reçoit toujours le texte
    /// brut, jamais une conversion précédente.
    fn convert(&self, committed: &str, tentative: &str) -> (String, String) {
        let text = format!("{committed}{tentative}");
        match chinese_variety_for_text(&text, &self.output_language) {
            Some(variety) => (
                convert_chinese_script(committed, variety, self.script),
                convert_chinese_script(tentative, variety, self.script),
            ),
            None => (committed.to_string(), tentative.to_string()),
        }
    }
}

/// Le nettoyage optionnel du texte ne doit jamais jeter un résultat réussi du modèle. La
/// transformation est pure et possède son entrée : récupérer le texte intact est donc
/// sans risque, même si un bug dans le filtrage des mots personnalisés ou de remplissage déroule la pile.
fn fail_open_text_transform<F>(raw: String, transform: F) -> String
where
    F: FnOnce(String) -> String,
{
    let fallback = raw.clone();
    match catch_unwind(AssertUnwindSafe(|| transform(raw))) {
        Ok(processed) => processed,
        Err(payload) => {
            error!(
                "Optional transcription text post-processing panicked: {}; using the raw transcription",
                panic_payload_message(payload.as_ref())
            );
            fallback
        }
    }
}

/// Détermine la tâche et la langue cible de traduction d'un run transcribe-cpp à partir des réglages.
///
/// « Traduire en anglais » ne se déclenche que si le modèle annonce la traduction.
/// Contrairement à transcribe-rs (qui force lui-même la cible à l'anglais quand son drapeau
/// `translate` est levé), transcribe-cpp exige une `target_language`
/// explicite : une cible nulle vaut par défaut la langue *source*, si bien qu'une source non anglaise
/// devient en silence par exemple es→es, et Canary rejette cette paire non annoncée.
/// Une source anglaise est entièrement sautée : en→en n'est pas une vraie traduction, et
/// ce cas survient par défaut puisque les modèles sans détection automatique ramènent l'intention à "en".
///
/// Renvoie `(task, target_language)`, prêt à placer dans `RunOptions`.
fn cpp_translation_task(
    translate_to_english: bool,
    model_supports_translate: bool,
    source_language: Option<&str>,
) -> (Task, Option<String>) {
    let translate_to_en =
        translate_to_english && model_supports_translate && source_language != Some("en");
    if translate_to_en {
        (Task::Translate, Some("en".to_string()))
    } else {
        (Task::Transcribe, None)
    }
}

/// Vide un canal de commandes de flux, en ignorant l'audio injecté, jusqu'à ce que l'appelant
/// finalise ou annule. Utilisé quand le streaming ne peut pas réellement tourner (modèle non
/// chargé ou incapable de streamer), pour que l'échange de finalisation aboutisse quand même
/// et que l'appelant se rabatte sur la transcription par lot.
fn drain_until_finalize(rx: mpsc::Receiver<StreamCmd>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            StreamCmd::Feed(_) => {}
            StreamCmd::Finalize { reply, .. } => {
                let _ = reply.send(Ok(None));
                break;
            }
            StreamCmd::Cancel => break,
        }
    }
}

/// Journalise les périphériques de calcul qu'enregistre transcribe-cpp.
///
/// Les périphériques sont listés par un processus worker de transcription (voir
/// [`crate::engine_supervisor`]) : l'initialisation du pilote GPU ne tourne donc jamais dans
/// le processus de l'app. Lister ouvre le GPU, ce qui sur macOS charge la bibliothèque Metal de
/// ggml et la compile quand le cache de shaders du système ne la contient pas encore
/// (premier lancement après une installation ou une mise à jour) : l'app appelle donc ceci depuis
/// un thread d'arrière-plan plutôt que sur son chemin de démarrage.
pub fn report_compute_devices(tm: &TranscriptionManager) {
    if transcribe_gpu_disabled_for_host() {
        warn!(
            "Windows x64 build is running under emulation on an ARM64 host; \
             disabling transcribe.cpp GPU acceleration and using CPU"
        );
    }
    match transcribe_compute_devices(&tm.engine) {
        Ok(devices) => info!(
            "transcribe-cpp initialized with {} compute device(s): [{}]",
            devices.len(),
            devices
                .iter()
                .map(|d| format!("{} ({})", d.name, d.kind))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Err(e) => warn!("transcribe-cpp compute devices are unavailable: {}", e),
    }
}

/// Liste lisible des périphériques de calcul transcribe-cpp, pour l'option
/// `--list-devices`. L'`index` affiché est la valeur à passer à
/// `--device-index`. Échoue si les périphériques n'ont pas pu être listés.
pub fn describe_compute_devices(tm: &TranscriptionManager) -> Result<Vec<String>> {
    Ok(transcribe_compute_devices(&tm.engine)?
        .into_iter()
        .map(|d| {
            let idx = d
                .index
                .map(|i| i.to_string())
                .unwrap_or_else(|| "-".to_string());
            let vram_mb = d.memory_total / (1024 * 1024);
            format!(
                "index={} kind={} name={} vram={}MB",
                idx,
                d.kind,
                d.label(),
                vram_mb
            )
        })
        .collect())
}

/// Fait correspondre le réglage d'accélérateur whisper à un [`Backend`] transcribe-cpp.
///
/// `Auto` laisse la bibliothèque choisir le meilleur périphérique (avec repli CPU), tandis que
/// `Cpu` impose strictement le CPU. `Gpu` ne subsiste que comme réglage associé à un
/// périphérique exact ; sans périphérique exact valide, il prend la nouvelle sémantique Auto
/// de l'ancien état GPU générique retiré. Un processus x64 émulé sur Windows ARM64 impose
/// strictement le CPU quel que soit le réglage.
fn select_transcribe_backend(setting: TranscribeAcceleratorSetting) -> Backend {
    select_transcribe_backend_for_host(setting, transcribe_gpu_disabled_for_host())
}

fn select_transcribe_backend_for_host(
    setting: TranscribeAcceleratorSetting,
    gpu_disabled: bool,
) -> Backend {
    match effective_transcribe_accelerator(setting, gpu_disabled) {
        TranscribeAcceleratorSetting::Cpu => Backend::Cpu,
        TranscribeAcceleratorSetting::Auto | TranscribeAcceleratorSetting::Gpu => Backend::Auto,
    }
}

/// Résout le choix de GPU enregistré par l'utilisateur en clé de périphérique sur laquelle le
/// worker doit charger. Les index de registre et les handles sont locaux au processus : les
/// réglages stockent donc une clé fondée sur le `device_id` stable du backend (avec repli
/// sur le nom pour les backends comme Metal qui n'en fournissent pas). Le
/// worker se rabat sur la sélection automatique si ce périphérique a disparu.
fn resolve_gpu_device(
    setting: TranscribeAcceleratorSetting,
    gpu_device: Option<&str>,
) -> Option<String> {
    if transcribe_gpu_disabled_for_host() || setting != TranscribeAcceleratorSetting::Gpu {
        return None;
    }
    gpu_device.map(str::to_string)
}

#[derive(Serialize, Clone, Debug, Type)]
pub struct GpuDeviceOption {
    pub id: String,
    pub name: String,
    pub total_vram_mb: usize,
}

fn transcribe_gpu_disabled_for_host() -> bool {
    crate::utils::is_windows_x64_emulated_on_arm64()
}

fn effective_transcribe_accelerator(
    setting: TranscribeAcceleratorSetting,
    gpu_disabled: bool,
) -> TranscribeAcceleratorSetting {
    if gpu_disabled {
        TranscribeAcceleratorSetting::Cpu
    } else {
        setting
    }
}

/// Les périphériques de calcul listés par le dernier worker. Sur un hôte sans accès GPU,
/// chaque worker est en CPU seul : il ne liste donc aucun GPU.
fn transcribe_compute_devices(engine: &EngineSupervisor) -> Result<Vec<DeviceInfo>> {
    engine
        .devices()
        .ok_or_else(|| anyhow::anyhow!("compute devices could not be listed (see the log for why)"))
}

fn available_transcribe_accelerators(gpu_disabled: bool) -> Vec<String> {
    if gpu_disabled {
        vec!["cpu".to_string()]
    } else {
        vec!["auto".to_string(), "cpu".to_string(), "gpu".to_string()]
    }
}

fn gpu_device_options(engine: &EngineSupervisor) -> Vec<GpuDeviceOption> {
    // Les périphériques de calcul GPU tels que listés par le dernier worker, pour qu'un GPU qui
    // revient soit repris. `id` est une clé d'identité persistante, jamais l'index de registre
    // local au processus. Elle utilise le device_id du backend quand il existe,
    // son nom sinon (Metal). `total_vram_mb` vaut 0 quand le
    // backend ne fournit pas la capacité. Vide si la liste a échoué.
    transcribe_compute_devices(engine)
        .unwrap_or_default()
        .into_iter()
        .filter(DeviceInfo::is_gpu)
        .map(|d| GpuDeviceOption {
            id: d.key.clone(),
            name: d.label().to_string(),
            total_vram_mb: (d.memory_total / (1024 * 1024)) as usize,
        })
        .collect()
}

#[derive(Serialize, Clone, Debug, Type)]
pub struct AvailableAccelerators {
    pub transcribe: Vec<String>,
    pub gpu_devices: Vec<GpuDeviceOption>,
}

/// Renvoie les accélérateurs disponibles pour ce processus sur son hôte actuel.
pub fn get_available_accelerators(tm: &TranscriptionManager) -> AvailableAccelerators {
    let transcribe_options = available_transcribe_accelerators(transcribe_gpu_disabled_for_host());

    AvailableAccelerators {
        transcribe: transcribe_options,
        gpu_devices: gpu_device_options(&tm.engine),
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)] // Voice : disposition amont conservée.
mod tests {
    use super::*;

    fn languages(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|code| (*code).to_string()).collect()
    }

    #[test]
    fn normal_hosts_preserve_every_transcribe_accelerator_setting() {
        for setting in [
            TranscribeAcceleratorSetting::Auto,
            TranscribeAcceleratorSetting::Cpu,
            TranscribeAcceleratorSetting::Gpu,
        ] {
            assert_eq!(effective_transcribe_accelerator(setting, false), setting);
        }
        assert_eq!(
            available_transcribe_accelerators(false),
            ["auto", "cpu", "gpu"]
        );
        assert_eq!(
            select_transcribe_backend_for_host(TranscribeAcceleratorSetting::Auto, false),
            Backend::Auto
        );
        assert_eq!(
            select_transcribe_backend_for_host(TranscribeAcceleratorSetting::Cpu, false),
            Backend::Cpu
        );
        assert_eq!(
            select_transcribe_backend_for_host(TranscribeAcceleratorSetting::Gpu, false),
            Backend::Auto
        );
    }

    #[test]
    fn emulated_x64_on_arm64_forces_every_transcribe_setting_to_cpu() {
        for setting in [
            TranscribeAcceleratorSetting::Auto,
            TranscribeAcceleratorSetting::Cpu,
            TranscribeAcceleratorSetting::Gpu,
        ] {
            assert_eq!(
                effective_transcribe_accelerator(setting, true),
                TranscribeAcceleratorSetting::Cpu
            );
            assert_eq!(
                select_transcribe_backend_for_host(setting, true),
                Backend::Cpu
            );
        }
        assert_eq!(available_transcribe_accelerators(true), ["cpu"]);
    }

    #[test]
    fn optional_text_transform_falls_back_to_raw_text_after_panic() {
        let raw = "原始轉錄。".to_string();
        let result = fail_open_text_transform(raw.clone(), |_| {
            panic!("simulated optional cleanup failure")
        });

        assert_eq!(result, raw);
    }

    #[test]
    fn non_chinese_output_is_never_converted() {
        let settings = AppSettings {
            chinese_script: ChineseScript::TraditionalTw,
            ..Default::default()
        };
        for evidence in [
            OutputLanguageEvidence::ModelDetected("ja".to_string()),
            OutputLanguageEvidence::UserSelected("en".to_string()),
            OutputLanguageEvidence::TranslatedToEnglish,
        ] {
            let result = post_process_transcription_text(
                "学校に行きます".to_string(),
                &settings,
                false,
                &evidence,
                &languages(&["zh", "ja", "en"]),
            );

            assert_eq!(result, "学校に行きます", "{evidence:?}");
        }
    }

    #[test]
    fn mixed_chinese_english_detected_as_english_is_converted() {
        // #2239 : Whisper étiquette comme anglais les runs mêlant mandarin et anglais.
        let settings = AppSettings {
            chinese_script: ChineseScript::TraditionalTw,
            filler_word_removal_enabled: false,
            ..Default::default()
        };
        let result = post_process_transcription_text(
            "欸我跟你说，我今天早上本来想要去咖啡厅工作，结果一打开电脑就发现，Oh my god, I forgot to charge my laptop last night.".to_string(),
            &settings,
            false,
            &OutputLanguageEvidence::ModelDetected("en".to_string()),
            &languages(&["zh", "en", "ja"]),
        );

        assert_eq!(
            result,
            "欸我跟你說，我今天早上本來想要去咖啡廳工作，結果一打開電腦就發現，Oh my god, I forgot to charge my laptop last night."
        );
    }

    #[test]
    fn preview_converts_mixed_text_but_not_japanese() {
        let preview = PreviewScript::new(
            ChineseScript::TraditionalTw,
            &OutputLanguageEvidence::Unknown,
        );
        assert_eq!(
            preview.convert("我跟你说，", "I forgot my laptop"),
            ("我跟你說，".to_string(), "I forgot my laptop".to_string())
        );
        assert_eq!(
            preview.convert("学校に", "行きます"),
            ("学校に".to_string(), "行きます".to_string())
        );
    }

    #[test]
    fn auto_detected_chinese_text_is_converted() {
        let settings = AppSettings {
            chinese_script: ChineseScript::Simplified,
            filler_word_removal_enabled: false,
            ..Default::default()
        };
        let result = post_process_transcription_text(
            "我們今天下午一起去學校圖書館看書，然後再去吃晚飯。".to_string(),
            &settings,
            false,
            &OutputLanguageEvidence::Unknown,
            &languages(&["zh", "en", "ja"]),
        );

        assert_eq!(result, "我们今天下午一起去学校图书馆看书，然后再去吃晚饭。");
    }

    #[test]
    fn portuguese_transcription_does_not_use_english_ui_filler_words() {
        let settings = AppSettings {
            app_language: "en".to_string(),
            selected_language: "pt-BR".to_string(),
            ..Default::default()
        };
        let supported = languages(&["en", "pt"]);
        let evidence =
            resolve_output_language_evidence(&settings, Some("pt"), false, &supported, false);

        let result = post_process_transcription_text(
            "eu vi um carro".to_string(),
            &settings,
            false,
            &evidence,
            &supported,
        );

        assert_eq!(
            evidence,
            OutputLanguageEvidence::UserSelected("pt".to_string())
        );
        assert_eq!(result, "eu vi um carro");
    }

    #[test]
    fn norwegian_alias_is_recorded_as_user_selected_evidence() {
        let settings = AppSettings {
            selected_language: "no".to_string(),
            ..Default::default()
        };

        let evidence = resolve_output_language_evidence(
            &settings,
            Some("nb"),
            false,
            &languages(&["nb"]),
            false,
        );

        assert_eq!(
            evidence,
            OutputLanguageEvidence::UserSelected("nb".to_string())
        );
    }

    #[test]
    fn auto_language_without_detection_skips_gated_filler_removal() {
        let settings = AppSettings {
            selected_language: "auto".to_string(),
            ..Default::default()
        };
        let evidence = resolve_output_language_evidence(
            &settings,
            None,
            false,
            &languages(&["en", "pt"]),
            false,
        );

        // Trop court pour une détection fiable sur le texte : le "um" filtré doit donc
        // survivre ; le "uhm" universel est retiré quoi qu'il arrive.
        let result = post_process_transcription_text(
            "um uhm ok".to_string(),
            &settings,
            false,
            &evidence,
            &languages(&["en", "pt"]),
        );

        assert_eq!(evidence, OutputLanguageEvidence::Unknown);
        assert_eq!(result, "um ok");
    }

    #[test]
    fn unknown_evidence_with_confident_text_detection_removes_gated_fillers() {
        let settings = AppSettings {
            selected_language: "auto".to_string(),
            ..Default::default()
        };

        let result = post_process_transcription_text(
            "um so the weather forecast said it would probably rain throughout the whole weekend"
                .to_string(),
            &settings,
            false,
            &OutputLanguageEvidence::Unknown,
            &languages(&["en", "pt", "es", "de"]),
        );

        assert_eq!(
            result,
            "so the weather forecast said it would probably rain throughout the whole weekend"
        );
    }

    #[test]
    fn unknown_evidence_with_portuguese_text_preserves_um() {
        let settings = AppSettings {
            selected_language: "auto".to_string(),
            ..Default::default()
        };

        let result = post_process_transcription_text(
            "eu vi um carro na rua ontem de manhã quando fui ao mercado".to_string(),
            &settings,
            false,
            &OutputLanguageEvidence::Unknown,
            &languages(&["en", "pt", "es", "de"]),
        );

        assert_eq!(
            result,
            "eu vi um carro na rua ontem de manhã quando fui ao mercado"
        );
    }

    #[test]
    fn model_detected_language_upgrades_unknown_evidence_only() {
        assert_eq!(
            with_model_detected_language(OutputLanguageEvidence::Unknown, Some("en".to_string())),
            OutputLanguageEvidence::ModelDetected("en".to_string())
        );
        assert_eq!(
            with_model_detected_language(OutputLanguageEvidence::Unknown, Some("auto".to_string())),
            OutputLanguageEvidence::Unknown
        );
        assert_eq!(
            with_model_detected_language(OutputLanguageEvidence::Unknown, None),
            OutputLanguageEvidence::Unknown
        );
        assert_eq!(
            with_model_detected_language(
                OutputLanguageEvidence::UserSelected("pt".to_string()),
                Some("en".to_string())
            ),
            OutputLanguageEvidence::UserSelected("pt".to_string())
        );
    }

    #[test]
    fn auto_language_uses_single_language_model_as_evidence() {
        let settings = AppSettings {
            selected_language: "auto".to_string(),
            ..Default::default()
        };

        let evidence =
            resolve_output_language_evidence(&settings, None, false, &languages(&["en"]), false);

        assert_eq!(
            evidence,
            OutputLanguageEvidence::ModelConstrained("en".to_string())
        );
    }

    #[test]
    fn unsupported_explicit_language_uses_model_fallback_as_evidence() {
        let settings = AppSettings {
            selected_language: "pt".to_string(),
            ..Default::default()
        };

        let evidence = resolve_output_language_evidence(
            &settings,
            Some("en"),
            false,
            &languages(&["en", "de"]),
            false,
        );

        assert_eq!(
            evidence,
            OutputLanguageEvidence::ModelConstrained("en".to_string())
        );
    }

    #[test]
    fn ignored_user_language_is_not_output_evidence() {
        let settings = AppSettings {
            // Parakeet V3 ignore les indications de langue et détecte lui-même, même quand une
            // sélection du modèle précédemment actif reste enregistrée.
            selected_language: "en".to_string(),
            ..Default::default()
        };
        let supported = languages(&["en", "de", "pt"]);

        let evidence = resolve_output_language_evidence(&settings, None, false, &supported, false);
        assert_eq!(evidence, OutputLanguageEvidence::Unknown);

        let result = post_process_transcription_text(
            "eu vi um carro".to_string(),
            &settings,
            false,
            &evidence,
            &supported,
        );
        assert_eq!(result, "eu vi um carro");
    }

    #[test]
    fn unapplied_transcribe_cpp_language_is_not_output_evidence() {
        let settings = AppSettings {
            selected_language: "en".to_string(),
            ..Default::default()
        };
        let supported = languages(&[]);
        let plan = transcribe_cpp_run_plan(false, "en", &supported, false);

        assert_eq!(plan.language, None);
        assert_eq!(
            resolve_output_language_evidence(
                &settings,
                plan.language.as_deref(),
                false,
                &supported,
                false,
            ),
            OutputLanguageEvidence::Unknown
        );
    }

    #[test]
    fn translated_output_is_treated_as_english() {
        let settings = AppSettings {
            selected_language: "pt".to_string(),
            ..Default::default()
        };

        let evidence = resolve_output_language_evidence(
            &settings,
            Some("pt"),
            false,
            &languages(&["en", "pt"]),
            true,
        );

        assert_eq!(evidence, OutputLanguageEvidence::TranslatedToEnglish);
    }

    #[test]
    fn transcribe_cpp_run_plan_skips_english_translation() {
        let plan = transcribe_cpp_run_plan(true, "en", &languages(&["en", "es"]), true);

        assert!(matches!(plan.task, Task::Transcribe));
        assert_eq!(plan.language.as_deref(), Some("en"));
        assert_eq!(plan.target_language, None);
    }

    #[test]
    fn transcribe_cpp_run_plan_translates_supported_non_english() {
        let plan = transcribe_cpp_run_plan(true, "es", &languages(&["en", "es"]), true);

        assert!(matches!(plan.task, Task::Translate));
        assert_eq!(plan.language.as_deref(), Some("es"));
        assert_eq!(plan.target_language.as_deref(), Some("en"));
    }

    #[test]
    fn transcribe_cpp_run_plan_requires_model_translation_support() {
        let plan = transcribe_cpp_run_plan(true, "es", &languages(&["en", "es"]), false);

        assert!(matches!(plan.task, Task::Transcribe));
        assert_eq!(plan.language.as_deref(), Some("es"));
        assert_eq!(plan.target_language, None);
    }

    #[test]
    fn fuzzy_correction_is_skipped_exactly_when_vocabulary_was_sent() {
        let settings = AppSettings {
            selected_language: "en".to_string(),
            custom_words: vec!["Tauri".to_string()],
            ..Default::default()
        };
        let evidence = OutputLanguageEvidence::UserSelected("en".to_string());
        let supported = languages(&["en"]);

        // Le modèle a déjà reçu le terme dans son prompt : on laisse sa sortie telle quelle.
        let prompted = post_process_transcription_text(
            "i use tauri every day".to_string(),
            &settings,
            true,
            &evidence,
            &supported,
        );
        assert_eq!(prompted, "i use tauri every day");

        // Aucun vocabulaire envoyé : la post-correction approximative corrige la casse.
        let corrected = post_process_transcription_text(
            "i use tauri every day".to_string(),
            &settings,
            false,
            &evidence,
            &supported,
        );
        assert_eq!(corrected, "i use Tauri every day");
    }

    #[test]
    fn custom_words_read_back_are_not_a_transcript() {
        let words = [
            "Tauri",
            "Qwen",
            "VRAM",
            "Claude",
            "Opus",
            "Codex",
            "GPT-6.1 Sol",
        ]
        .map(String::from);

        // Les formes renvoyées par Qwen3-ASR pour des enregistrements de bruit ambiant (ticket amont #2498).
        for echo in [
            "Tauri Qwen VRAM Claude Opus Codex GPT-6.1 Sol.",
            "手 Tauri Qwen VRAM Claude Opus Codex GPT-6.1 Sol.",
            // Seulement la fin de la liste, comme pour une longue liste.
            "Claude Opus Codex GPT-6.1 Sol",
            // Précédée d'un mot à lui.
            "Ich bin ein Tauri Qwen VRAM Claude Opus Codex GPT-6.1 Sol",
        ] {
            assert!(echoes_vocabulary(echo, &words), "{echo}");
        }

        for speech in [
            "",
            "Okay.",
            "I asked Claude to compare Opus and Codex on my Tauri fork.",
            // Trop peu nombreux pour les distinguer de quelqu'un qui les prononce.
            "Claude Opus",
            "GPT-6.1 Sol",
            // Pas l'ordre de la liste.
            "Codex, Opus, Claude",
        ] {
            assert!(!echoes_vocabulary(speech, &words), "{speech}");
        }
        assert!(!echoes_vocabulary("Tauri Qwen VRAM", &[]));
    }
}

impl Drop for TranscriptionManager {
    fn drop(&mut self) {
        // Pas d'arrêt sauf s'il s'agit du tout dernier clone. TranscriptionManager
        // est cloné par initiate_model_load() et par le thread surveillant : la disparition de
        // ces clones ne doit pas tuer le surveillant. Le thread surveillant détient
        // son propre clone, donc le strong_count de current_model_id est toujours >= 2 tant que
        // le surveillant est vivant. (current_model_id n'est jamais cloné qu'avec
        // le gestionnaire ; shutdown_signal ne l'est pas, puisque le surveillant en détient aussi
        // un clone indépendant.) Quand il atteint 1, seule cette instance
        // reste et on peut s'arrêter sans risque.
        if Arc::strong_count(&self.current_model_id) > 1 {
            return;
        }

        // Signale au thread surveillant de s'arrêter
        self.shutdown_signal.store(true, Ordering::Relaxed);

        // Attend que le thread se termine proprement.
        // On utilise match au lieu de unwrap pour ne pas paniquer si le mutex est
        // empoisonné : une panique dans Drop appelle abort().
        let mut guard = match self.watcher_handle.lock() {
            Ok(g) => g,
            Err(e) => {
                warn!("Recovered poisoned watcher_handle mutex during TranscriptionManager drop — a panic occurred earlier this session");
                e.into_inner()
            }
        };
        if let Some(handle) = guard.take() {
            if let Err(e) = handle.join() {
                warn!("Failed to join idle watcher thread: {:?}", e);
            } else {
                debug!("Idle watcher thread joined successfully");
            }
        }
    }
}
