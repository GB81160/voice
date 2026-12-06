//! Capture d'une réunion : le micro et le son du PC, côte à côte.
//!
//! Les deux passent par cpal (la copie de rodio, comme pour les sons de retour). Sous
//! WASAPI, un flux d'entrée construit sur un périphérique de *sortie* enregistre ce que ce
//! périphérique joue (loopback), ce que cpal active tout seul : voir
//! `cpal::host::wasapi::Host` (« If you use a WASAPI output device as an
//! input device it will transparently enable loopback mode ») et
//! `AUDCLNT_STREAMFLAGS_LOOPBACK` dans son `build_input_stream_raw_inner`
//! (cpal 0.18.2). Les autres hôtes refusent un tel flux : la réunion tourne alors sur
//! le micro seul.
//!
//! Un seul thread possède les deux flux. À chaque [`TICK`], il rééchantillonne ce qu'ils
//! ont livré à 16 kHz, prend la même quantité de chacun (en complétant une source qui
//! n'a rien livré : le loopback WASAPI n'envoie aucun paquet tant que rien ne joue),
//! les mixe, écrit le fichier FLAC et coupe les prises de parole aux pauses pour
//! la transcription (`blocks`).
//!
//! Un périphérique qui disparaît (casque débranché) signale une erreur par
//! le callback d'erreur de son flux, mais cpal 0.18.2 ne surveille que les flux du
//! périphérique *par défaut* (`host/wasapi/stream.rs`) : un périphérique choisi par l'utilisateur
//! est aussi cherché dans la liste des périphériques toutes les [`WATCH_EVERY`]. Dans les deux cas,
//! la réunion continue avec l'autre source et essaie toutes les
//! [`RETRY_EVERY`] de rouvrir le périphérique, puis celui par défaut du système. La perte
//! n'est annoncée que si elle dure [`SWITCH_GRACE`] : un changement du périphérique par
//! défaut de Windows donne un seul `deviceBack` (« a basculé sur … »).
//!
//! Les prises de parole attendent la transcription dans un canal non borné, mais pas
//! plus de [`MAX_PENDING`] sont envoyées : au-delà, une prise de parole est sautée
//! (son audio reste dans le fichier FLAC) et l'utilisateur est prévenu une fois.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rodio::cpal::{
    self,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use tauri::{AppHandle, Emitter};

use super::blocks::{ms_for_samples, samples_for_ms, Utterance, UtteranceCutter};
use super::flac::FlacWriter;
use super::mixer::{self, MonoResampler, SilenceTracker};
use super::transcriber::Job;
use super::{
    emit_alert, MeetingAlertKind, MeetingAudioDevice, MeetingDevices, MeetingError, MeetingStatus,
    Shared, STATUS_EVENT,
};

/// Fréquence à laquelle le thread de capture mixe.
const TICK: Duration = Duration::from_millis(100);
/// Le mixage tourne avec ce retard sur l'horloge murale, pour que les deux captures aient
/// livré leur audio pour l'instant en cours de mixage.
const LAG_MS: u64 = 250;
/// Audio qu'une source peut avoir en avance sur le mixage avant que ses plus anciens échantillons
/// soient jetés (son horloge va plus vite que l'horloge murale).
const MAX_BACKLOG_MS: u64 = 750;
/// Entre deux tentatives de réouverture d'un périphérique perdu.
const RETRY_EVERY: Duration = Duration::from_secs(2);
/// L'en-tête FLAC est mis à jour à cette fréquence.
const FLAC_SYNC_EVERY: Duration = Duration::from_secs(10);
/// `meeting-status` est émis à cette fréquence.
const STATUS_EVERY: Duration = Duration::from_secs(1);
/// Durée pendant laquelle `meeting_start` attend l'ouverture des périphériques.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// Fréquence à laquelle un périphérique choisi est cherché dans la liste des périphériques.
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// Un périphérique perdu puis revenu dans ce délai (le périphérique par défaut de Windows a changé)
/// donne un seul `deviceBack`, sans `deviceLost`.
const SWITCH_GRACE: Duration = Duration::from_secs(3);
/// Nombre maximal de prises de parole en attente de transcription : environ 10 minutes de
/// retard avec des prises de parole de 20 s au plus.
const MAX_PENDING: i64 = 30;
/// Une fois la file redescendue à ce niveau, un nouveau débordement est de nouveau annoncé.
const PENDING_CALM: i64 = MAX_PENDING / 2;
/// Le mixage rattrape au plus cette durée d'un coup (après une mise en veille du PC,
/// l'horloge murale saute de minutes que personne n'a enregistrées).
const MAX_CATCH_UP_MS: u64 = 3_000;

/// Le micro ou le son du PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Mic,
    System,
}

impl SourceKind {
    fn label(self) -> &'static str {
        match self {
            Self::Mic => "micro",
            Self::System => "son du PC",
        }
    }

    fn lost_message(self) -> &'static str {
        match self {
            Self::Mic => "Micro perdu (casque débranché ?). La réunion continue avec le son du PC, Voice essaie de rebasculer sur le micro par défaut.",
            Self::System => "Sortie audio perdue (casque débranché ?). La réunion continue avec ton micro, Voice essaie de rebasculer sur la sortie par défaut.",
        }
    }

    /// `switched` : la capture est passée sur un autre périphérique sans que sa perte
    /// ait été annoncée.
    fn back_message(self, name: &str, switched: bool) -> String {
        let what = match self {
            Self::Mic => "du micro",
            Self::System => "du son du PC",
        };
        let how = if switched {
            "a basculé sur"
        } else {
            "a repris sur"
        };
        format!("La capture {what} {how} « {name} ».")
    }

    fn silent_alert(self) -> (MeetingAlertKind, &'static str) {
        match self {
            Self::Mic => (
                MeetingAlertKind::MicSilent,
                "Ton micro ne capte rien depuis 20 secondes. Vérifie qu'il n'est pas coupé.",
            ),
            Self::System => (
                MeetingAlertKind::SystemSilent,
                "Aucun son du PC depuis 20 secondes. Vérifie la sortie audio choisie.",
            ),
        }
    }
}

/// Quand un périphérique perdu a été perdu et si l'utilisateur a été prévenu.
#[derive(Debug, Default)]
struct LossNotice {
    lost_at: Option<Instant>,
    announced: bool,
    /// Le périphérique sur lequel la capture tournait avant.
    previous: Option<String>,
}

impl LossNotice {
    /// Le périphérique a disparu (une seconde perte avant son retour ne change
    /// rien).
    fn lost(&mut self, now: Instant, previous: Option<String>) {
        if self.lost_at.is_none() {
            self.lost_at = Some(now);
            self.announced = false;
            self.previous = previous;
        }
    }

    /// La perte a déjà été annoncée (un périphérique qui ne s'est jamais ouvert).
    fn lost_announced(&mut self, now: Instant) {
        self.lost_at = Some(now);
        self.announced = true;
    }

    /// Indique s'il faut annoncer la perte maintenant : une fois, après [`SWITCH_GRACE`].
    fn due(&mut self, now: Instant) -> bool {
        match self.lost_at {
            Some(at) if !self.announced && now.duration_since(at) >= SWITCH_GRACE => {
                self.announced = true;
                true
            }
            _ => false,
        }
    }

    /// La capture tourne de nouveau sur `name` : indique s'il faut dire qu'elle a basculé (une
    /// perte non annoncée, vers un autre périphérique).
    fn back(&mut self, name: &str) -> bool {
        let switched = !self.announced && self.previous.as_deref() != Some(name);
        *self = Self::default();
        switched
    }
}

/// Indique si un périphérique ouvert par son id a disparu : absent de la liste des périphériques
/// actifs. Une énumération ratée ne prouve rien.
fn device_gone(watched: Option<&str>, listed: Option<&[String]>) -> bool {
    match (watched, listed) {
        (Some(id), Some(listed)) => !listed.iter().any(|l| l == id),
        _ => false,
    }
}

/// Les ids des périphériques actifs (entrées et sorties).
fn listed_ids() -> Option<Vec<String>> {
    let host = crate::audio_toolkit::get_cpal_host();
    host.devices()
        .ok()
        .map(|devices| devices.filter_map(|d| device_id(&d)).collect())
}

/// Ce qu'il faut faire d'une prise de parole, selon la file.
#[derive(Debug, PartialEq, Eq)]
enum Admit {
    Send,
    /// Sautée ; `warn` : la première de ce débordement.
    Skip {
        warn: bool,
    },
}

/// Borne la file de transcription.
#[derive(Debug, Default)]
struct Backlog {
    skipped: u64,
    warned: bool,
}

impl Backlog {
    fn admit(&mut self, pending: i64) -> Admit {
        if pending <= PENDING_CALM {
            self.warned = false;
        }
        if pending < MAX_PENDING {
            return Admit::Send;
        }
        self.skipped += 1;
        let warn = !self.warned;
        self.warned = true;
        Admit::Skip { warn }
    }
}

const BACKLOG_MESSAGE: &str = "La transcription a trop de retard : des passages de la réunion n'auront pas de texte. Leur audio reste dans l'enregistrement.";

/// Indique si une erreur de flux signifie que le flux a disparu (le périphérique a été
/// débranché, ou le périphérique par défaut a changé sous lui). Les sous-alimentations et une
/// priorité temps réel refusée laissent le flux tourner.
#[must_use]
pub fn is_fatal(kind: cpal::ErrorKind) -> bool {
    !matches!(
        kind,
        cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceBusy
    )
}

fn device_name(device: &cpal::Device) -> String {
    device.description().map_or_else(
        |_| "Périphérique sans nom".to_owned(),
        |d| d.name().to_owned(),
    )
}

fn device_id(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.to_string())
}

fn list(
    devices: impl Iterator<Item = cpal::Device>,
    default_id: Option<&str>,
) -> Vec<MeetingAudioDevice> {
    devices
        .filter_map(|device| {
            let id = device_id(&device)?;
            Some(MeetingAudioDevice {
                is_default: default_id == Some(id.as_str()),
                name: device_name(&device),
                id,
            })
        })
        .collect()
}

/// Les micros et les sorties dont le son peut être enregistré.
pub fn list_devices() -> Result<MeetingDevices, MeetingError> {
    let host = crate::audio_toolkit::get_cpal_host();
    let default_in = host.default_input_device().and_then(|d| device_id(&d));
    let default_out = host.default_output_device().and_then(|d| device_id(&d));
    let inputs = host
        .input_devices()
        .map_err(|e| MeetingError::Audio(e.to_string()))?;
    let outputs = host
        .output_devices()
        .map_err(|e| MeetingError::Audio(e.to_string()))?;
    Ok(MeetingDevices {
        inputs: list(inputs, default_in.as_deref()),
        outputs: list(outputs, default_out.as_deref()),
    })
}

/// Une erreur de flux, envoyée par le callback d'erreur de cpal au thread de capture.
struct Fault {
    kind: SourceKind,
    generation: u64,
    error: cpal::ErrorKind,
}

/// Une capture ouverte.
struct Opened {
    stream: cpal::Stream,
    rx: Receiver<Vec<f32>>,
    rate: u32,
    name: String,
    /// L'id par lequel elle a été ouverte, quand l'utilisateur l'a choisie (cpal ne
    /// signale pas sa perte).
    chosen_id: Option<String>,
}

/// Trouve le périphérique à ouvrir : celui choisi s'il est là (avec son id),
/// sinon celui par défaut du système pour `kind`.
fn find_device(kind: SourceKind, wanted: Option<&str>) -> Option<(cpal::Device, Option<String>)> {
    let host = crate::audio_toolkit::get_cpal_host();
    if let Some(id) = wanted {
        let found = id
            .parse::<cpal::DeviceId>()
            .ok()
            .and_then(|id| host.device_by_id(&id));
        if let Some(device) = found {
            return Some((device, Some(id.to_owned())));
        }
        tracing::info!(target: "voice::meeting", source = kind.label(), "périphérique choisi absent, repli sur celui par défaut");
    }
    match kind {
        SourceKind::Mic => host.default_input_device(),
        SourceKind::System => host.default_output_device(),
    }
    .map(|device| (device, None))
}

fn open(
    kind: SourceKind,
    wanted: Option<&str>,
    generation: u64,
    faults: &Sender<Fault>,
) -> Result<Opened, String> {
    let (device, chosen_id) =
        find_device(kind, wanted).ok_or_else(|| "aucun périphérique".to_owned())?;
    let name = device_name(&device);
    // Un périphérique de sortie refuse `default_input_config` (« Device does not
    // support input ») : son format de mixage vient de `default_output_config`, et
    // un flux d'entrée construit avec lui est une capture en loopback.
    let config = match kind {
        SourceKind::Mic => device.default_input_config(),
        SourceKind::System => device.default_output_config(),
    }
    .map_err(|e| e.to_string())?;
    let channels = usize::from(config.channels());
    let rate = config.sample_rate();
    let stream_config = config.config();
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let fault_tx = faults.clone();
    let on_error = move |error: cpal::Error| {
        let _ = fault_tx.send(Fault {
            kind,
            generation,
            error: error.kind(),
        });
    };
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            stream_config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                let _ = tx.send(mixer::downmix(data, channels));
            },
            on_error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            stream_config,
            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                let floats: Vec<f32> = data.iter().map(|&s| f32::from(s) / 32_768.0).collect();
                let _ = tx.send(mixer::downmix(&floats, channels));
            },
            on_error,
            None,
        ),
        cpal::SampleFormat::I32 => device.build_input_stream(
            stream_config,
            move |data: &[i32], _: &cpal::InputCallbackInfo| {
                #[allow(clippy::cast_precision_loss)]
                // 24 bits d'un échantillon de 32 bits suffisent largement
                let floats: Vec<f32> = data.iter().map(|&s| s as f32 / 2_147_483_648.0).collect();
                let _ = tx.send(mixer::downmix(&floats, channels));
            },
            on_error,
            None,
        ),
        other => return Err(format!("format d'échantillon non géré : {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(Opened {
        stream,
        rx,
        rate,
        name,
        chosen_id,
    })
}

/// L'une des deux captures, telle que le thread de capture la voit.
struct Source {
    kind: SourceKind,
    /// Le périphérique choisi par l'utilisateur (`None` : celui par défaut du système).
    wanted: Option<String>,
    generation: u64,
    stream: Option<cpal::Stream>,
    rx: Option<Receiver<Vec<f32>>>,
    resampler: Option<MonoResampler>,
    /// Audio à 16 kHz en attente de mixage.
    queue: VecDeque<f32>,
    /// Quand réessayer de rouvrir un périphérique perdu ; `None` tant qu'il tourne.
    retry_at: Option<Instant>,
    silence: SilenceTracker,
    level: f32,
    /// L'id du périphérique choisi tant que la capture tourne dessus.
    watched: Option<String>,
    /// Le périphérique sur lequel la capture tourne.
    name: Option<String>,
    notice: LossNotice,
}

impl Source {
    fn new(kind: SourceKind, wanted: Option<String>) -> Self {
        Self {
            kind,
            wanted,
            generation: 0,
            stream: None,
            rx: None,
            resampler: None,
            queue: VecDeque::new(),
            retry_at: None,
            silence: SilenceTracker::default(),
            level: 0.0,
            watched: None,
            name: None,
            notice: LossNotice::default(),
        }
    }

    fn is_running(&self) -> bool {
        self.stream.is_some()
    }

    /// Ouvre le périphérique (celui choisi, sinon celui par défaut). Renvoie son nom.
    fn open(&mut self, faults: &Sender<Fault>, use_default: bool) -> Result<String, String> {
        self.generation += 1;
        let wanted = if use_default {
            None
        } else {
            self.wanted.as_deref()
        };
        let opened = open(self.kind, wanted, self.generation, faults)?;
        self.resampler = Some(MonoResampler::new(opened.rate).map_err(|e| e.to_string())?);
        self.stream = Some(opened.stream);
        self.rx = Some(opened.rx);
        self.queue.clear();
        self.retry_at = None;
        self.silence.reset();
        self.watched = opened.chosen_id;
        self.name = Some(opened.name.clone());
        tracing::info!(target: "voice::meeting", source = self.kind.label(), frequence = opened.rate, "capture ouverte");
        Ok(opened.name)
    }

    /// Libère le flux après la disparition de son périphérique ; la perte est annoncée
    /// plus tard si elle dure (voir [`LossNotice`]).
    fn lose(&mut self) {
        if self.stream.is_some() {
            self.notice.lost(Instant::now(), self.name.take());
        }
        self.watched = None;
        self.stream = None;
        self.rx = None;
        self.resampler = None;
        self.queue.clear();
        self.level = 0.0;
        self.retry_at = Some(Instant::now());
    }

    /// Déplace ce que le flux a livré dans `queue`, à 16 kHz.
    fn drain(&mut self) {
        let (Some(rx), Some(resampler)) = (self.rx.as_ref(), self.resampler.as_mut()) else {
            return;
        };
        while let Ok(chunk) = rx.try_recv() {
            if let Err(e) = resampler.push(&chunk, &mut self.queue) {
                tracing::warn!(target: "voice::meeting", source = self.kind.label(), erreur = %e, "audio ignoré");
            }
        }
    }
}

/// Ce dont le thread de capture a besoin de la réunion.
pub(super) struct CaptureSetup {
    pub app: AppHandle,
    pub shared: Arc<Shared>,
    pub input: Option<String>,
    pub output: Option<String>,
    pub flac_path: PathBuf,
    pub jobs: Sender<Job>,
}

/// Ce que laisse une capture terminée.
pub(super) struct CaptureOutcome {
    /// Audio enregistré, en millisecondes.
    pub duration_ms: i64,
    /// Le fichier FLAC a été écrit jusqu'au bout.
    pub audio_complete: bool,
}

/// Le thread de capture d'une réunion en cours.
pub(super) struct CaptureHandle {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<CaptureOutcome>,
}

impl CaptureHandle {
    /// Arrête la capture et attend le dernier bloc et le fichier FLAC.
    pub fn stop(self) -> Option<CaptureOutcome> {
        self.stop.store(true, Ordering::Release);
        let outcome = self.thread.join().ok();
        if outcome.is_none() {
            tracing::error!(target: "voice::meeting", "le fil de capture s'est arrêté brutalement");
        }
        outcome
    }
}

/// Ouvre les deux captures et démarre le thread de capture. N'échoue que quand
/// ni le micro ni le son du PC ne peuvent être ouverts, ou que le fichier FLAC
/// ne peut pas être créé.
pub(super) fn start(setup: CaptureSetup) -> Result<CaptureHandle, MeetingError> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), MeetingError>>(1);
    let thread_stop = Arc::clone(&stop);
    let thread = thread::Builder::new()
        .name("voice-meeting-capture".into())
        .spawn(move || run(setup, &thread_stop, &ready_tx))
        .map_err(|e| MeetingError::Audio(e.to_string()))?;
    let ready = ready_rx.recv_timeout(OPEN_TIMEOUT).unwrap_or_else(|_| {
        Err(MeetingError::Audio(
            "les périphériques ne répondent pas".into(),
        ))
    });
    match ready {
        Ok(()) => Ok(CaptureHandle { stop, thread }),
        // Le thread s'en va de lui-même (on lui a dit de s'arrêter, ou il a déjà
        // échoué) ; on ne l'attend pas, car un périphérique bloqué bloquerait ici.
        Err(e) => {
            stop.store(true, Ordering::Release);
            drop(thread);
            Err(e)
        }
    }
}

/// L'état du thread de capture.
struct Capture {
    app: AppHandle,
    shared: Arc<Shared>,
    jobs: Sender<Job>,
    faults: Sender<Fault>,
    fault_rx: Receiver<Fault>,
    sources: [Source; 2],
    flac: Option<FlacWriter>,
    cutter: UtteranceCutter,
    /// Temps 0 de l'enregistrement : quand la boucle de mixage a démarré, les deux flux
    /// ouverts et ce qu'ils avaient livré avant jeté.
    origin: Instant,
    /// Échantillons mixés jusqu'ici.
    produced: u64,
    /// Échantillons d'horloge murale jamais enregistrés (le PC était en veille).
    skipped: u64,
    backlog: Backlog,
    last_sync: Instant,
    last_status: Instant,
    last_watch: Instant,
    audio_complete: bool,
}

impl Capture {
    fn alert(&self, kind: MeetingAlertKind, message: String) {
        emit_alert(&self.app, self.shared.id, kind, message);
    }

    /// Ferme les flux dont le périphérique a disparu.
    fn handle_faults(&mut self) {
        while let Ok(fault) = self.fault_rx.try_recv() {
            let Some(index) = self.sources.iter().position(|s| s.kind == fault.kind) else {
                continue;
            };
            let source = &mut self.sources[index];
            if fault.generation != source.generation || !source.is_running() {
                continue;
            }
            if is_fatal(fault.error) {
                tracing::warn!(target: "voice::meeting", source = source.kind.label(), erreur = ?fault.error, "périphérique perdu");
                source.lose();
            } else {
                tracing::debug!(target: "voice::meeting", source = source.kind.label(), erreur = ?fault.error, "incident de flux sans gravité");
            }
        }
    }

    /// Toutes les [`WATCH_EVERY`], libère les flux des périphériques choisis qui ont quitté
    /// la liste des périphériques (cpal ne signale rien pour eux).
    fn watch_devices(&mut self) {
        if self.last_watch.elapsed() < WATCH_EVERY {
            return;
        }
        self.last_watch = Instant::now();
        if !self
            .sources
            .iter()
            .any(|s| s.is_running() && s.watched.is_some())
        {
            return;
        }
        let listed = listed_ids();
        for source in &mut self.sources {
            if source.is_running() && device_gone(source.watched.as_deref(), listed.as_deref()) {
                tracing::warn!(target: "voice::meeting", source = source.kind.label(), "périphérique choisi disparu");
                source.lose();
            }
        }
    }

    /// Démarre l'horloge de l'enregistrement maintenant. Ce que les flux ont livré pendant
    /// l'ouverture des périphériques et du détecteur de parole est jeté : le
    /// premier mixage le placerait à 0 puis compléterait jusqu'à l'horloge (un clic du
    /// micro à l'ouverture devenait de la « parole » à 0 ms), et les deux sources,
    /// ouvertes l'une après l'autre, démarreraient décalées.
    fn start_clock(&mut self) {
        for source in &mut self.sources {
            source.drain();
            source.queue.clear();
        }
        self.origin = Instant::now();
    }

    /// Annonce les pertes qui ont duré [`SWITCH_GRACE`].
    fn announce_losses(&mut self) {
        let now = Instant::now();
        let due: Vec<&'static str> = self
            .sources
            .iter_mut()
            .filter_map(|s| s.notice.due(now).then(|| s.kind.lost_message()))
            .collect();
        for message in due {
            self.alert(MeetingAlertKind::DeviceLost, message.to_owned());
        }
    }

    /// Publie quelles sources tournent (`micOk`, `systemOk`).
    fn publish_sources(&self) {
        let [mic, system] = &self.sources;
        self.shared.set_ok(true, mic.is_running());
        self.shared.set_ok(false, system.is_running());
    }

    /// Rouvre les périphériques perdus : celui choisi s'il est revenu, sinon celui par défaut.
    fn retry_lost(&mut self) {
        for index in 0..self.sources.len() {
            let source = &mut self.sources[index];
            let Some(at) = source.retry_at else { continue };
            if Instant::now() < at {
                continue;
            }
            let reopened = source
                .open(&self.faults, false)
                .or_else(|_| source.open(&self.faults, true));
            if let Ok(name) = reopened {
                let switched = source.notice.back(&name);
                let message = source.kind.back_message(&name, switched);
                self.alert(MeetingAlertKind::DeviceBack, message);
            } else {
                source.lose();
                source.retry_at = Some(Instant::now() + RETRY_EVERY);
            }
        }
    }

    /// Mixe ce qui est arrivé jusqu'à l'horloge murale (moins [`LAG_MS`], ou tout
    /// à l'arrêt), puis l'écrit et coupe les blocs.
    fn mix(&mut self, stopping: bool) {
        for source in &mut self.sources {
            source.drain();
        }
        let elapsed_ms = u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
        let target_ms = if stopping {
            elapsed_ms
        } else {
            elapsed_ms.saturating_sub(LAG_MS)
        };
        let target = (samples_for_ms(target_ms) as u64).saturating_sub(self.skipped);
        let (due, skip) = mixer::due(
            target,
            self.produced,
            samples_for_ms(MAX_CATCH_UP_MS) as u64,
        );
        if skip > 0 {
            self.skipped += skip;
            tracing::warn!(target: "voice::meeting", ecart_ms = ms_for_samples(skip), "temps non enregistré (mise en veille ?), rattrapage borné");
        }
        let n = usize::try_from(due).unwrap_or(0);
        if n == 0 {
            return;
        }
        let tick_ms = ms_for_samples(n as u64);
        let max_backlog = samples_for_ms(MAX_BACKLOG_MS);
        let mut chunks: Vec<Vec<f32>> = Vec::with_capacity(2);
        let mut alerts = Vec::new();
        for source in &mut self.sources {
            let chunk = mixer::take_aligned(&mut source.queue, n, max_backlog);
            // Un périphérique perdu est signalé comme tel, pas comme un silence.
            if source.is_running() {
                let rms = mixer::rms(&chunk);
                source.level = mixer::level(rms);
                if source.silence.update(mixer::is_silent(rms), tick_ms) {
                    alerts.push(source.kind.silent_alert());
                }
            }
            chunks.push(chunk);
        }
        for (kind, message) in alerts {
            self.alert(kind, message.to_owned());
        }
        let mixed = mixer::mix(&chunks[0], &chunks[1]);
        self.produced += n as u64;

        if let Some(writer) = self.flac.as_mut() {
            if let Err(e) = writer.write(&mixed) {
                tracing::error!(target: "voice::meeting", erreur = %e, "enregistrement audio interrompu");
                self.flac = None;
                self.audio_complete = false;
            }
        }
        for utterance in self.cutter.push(&mixed) {
            self.send(utterance);
        }
        let [mic, system] = &self.sources;
        self.shared.set_levels(
            mic.level,
            system.level,
            mic.silence.silent_ms(),
            system.silence.silent_ms(),
        );
    }

    /// Envoie une prise de parole à la transcription, sauf si [`MAX_PENDING`]
    /// attendent déjà (voir [`Backlog`]).
    fn send(&mut self, utterance: Utterance) {
        match self.backlog.admit(self.shared.pending()) {
            Admit::Send => {
                self.shared.add_pending(1);
                if self.jobs.send(Job::Utterance(utterance)).is_err() {
                    self.shared.add_pending(-1);
                }
            }
            Admit::Skip { warn } => {
                tracing::warn!(target: "voice::meeting", enonce = utterance.index, "file de transcription pleine, énoncé sauté");
                if warn {
                    self.alert(
                        MeetingAlertKind::TranscriptionGap,
                        BACKLOG_MESSAGE.to_owned(),
                    );
                }
            }
        }
    }

    /// Garde l'en-tête FLAC à jour et émet `meeting-status`.
    fn housekeeping(&mut self) {
        if let Some(writer) = self.flac.as_mut() {
            if self.last_sync.elapsed() >= FLAC_SYNC_EVERY {
                self.last_sync = Instant::now();
                if let Err(e) = writer.sync() {
                    tracing::warn!(target: "voice::meeting", erreur = %e, "en-tête FLAC non mis à jour");
                }
            }
        }
        if self.last_status.elapsed() >= STATUS_EVERY {
            self.last_status = Instant::now();
            let _ = self.app.emit(
                STATUS_EVENT,
                MeetingStatus {
                    active: Some(self.shared.snapshot()),
                },
            );
        }
    }

    /// Envoie le dernier bloc et complète le fichier FLAC.
    fn finish(mut self) -> CaptureOutcome {
        // Les flux d'abord : plus rien n'entre.
        for source in &mut self.sources {
            source.stream = None;
        }
        for utterance in self.cutter.finish() {
            self.send(utterance);
        }
        let _ = self.jobs.send(Job::End);
        if self.backlog.skipped > 0 {
            tracing::warn!(target: "voice::meeting", enonces = self.backlog.skipped, "énoncés sautés faute de transcription à temps");
        }
        if let Some(writer) = self.flac.take() {
            if let Err(e) = writer.finish() {
                tracing::error!(target: "voice::meeting", erreur = %e, "fin du fichier audio non écrite");
                self.audio_complete = false;
            }
        }
        let duration_ms = ms_for_samples(self.produced);
        tracing::info!(target: "voice::meeting", duree_ms = duration_ms, "capture terminée");
        CaptureOutcome {
            duration_ms,
            audio_complete: self.audio_complete,
        }
    }
}

const NOTHING: CaptureOutcome = CaptureOutcome {
    duration_ms: 0,
    audio_complete: false,
};

/// Silero, le détecteur que la dictée utilise pour le découpage des longues dictées (ses
/// probabilités et seuils). `None` quand il ne peut pas se charger : la réunion
/// est alors coupée toutes les 20 s.
fn speech_scorer(app: &AppHandle) -> Option<Box<dyn crate::audio_toolkit::vad::SpeechScorer>> {
    crate::managers::audio::create_detector(crate::settings::VadBackend::Silero, app)
        .map_err(|e| {
            tracing::warn!(target: "voice::meeting", erreur = %e, "détection de parole indisponible, découpage toutes les 20 s");
        })
        .ok()
}

/// Le thread de capture : ouvre les périphériques, rend compte à `start` via
/// `ready`, puis mixe jusqu'à `stop`.
fn run(
    setup: CaptureSetup,
    stop: &AtomicBool,
    ready: &SyncSender<Result<(), MeetingError>>,
) -> CaptureOutcome {
    let CaptureSetup {
        app,
        shared,
        input,
        output,
        flac_path,
        jobs,
    } = setup;
    let (faults, fault_rx) = mpsc::channel::<Fault>();
    let mut sources = [
        Source::new(SourceKind::Mic, input),
        Source::new(SourceKind::System, output),
    ];
    let mut failures = Vec::new();
    for source in &mut sources {
        if let Err(e) = source.open(&faults, false) {
            tracing::warn!(target: "voice::meeting", source = source.kind.label(), erreur = %e, "capture impossible");
            failures.push(format!("{} : {e}", source.kind.label()));
            source.lose();
            // Annoncé tout de suite plus bas (et dans `micOk` / `systemOk`).
            source.notice.lost_announced(Instant::now());
        }
    }
    let [mic, system] = &sources;
    shared.set_ok(true, mic.is_running());
    shared.set_ok(false, system.is_running());
    // `start` a cessé d'attendre : partir sans rien créer.
    if stop.load(Ordering::Acquire) {
        return NOTHING;
    }
    if sources.iter().all(|s| !s.is_running()) {
        let _ = ready.send(Err(MeetingError::NoDevice(failures.join(" ; "))));
        return NOTHING;
    }
    let flac = match FlacWriter::create(&flac_path) {
        Ok(writer) => writer,
        Err(e) => {
            let _ = ready.send(Err(MeetingError::Audio(e.to_string())));
            return NOTHING;
        }
    };
    let _ = ready.send(Ok(()));
    let scorer = speech_scorer(&app);

    let mut capture = Capture {
        app,
        shared,
        jobs,
        faults,
        fault_rx,
        sources,
        flac: Some(flac),
        cutter: UtteranceCutter::new(scorer),
        origin: Instant::now(),
        produced: 0,
        skipped: 0,
        backlog: Backlog::default(),
        last_sync: Instant::now(),
        last_status: Instant::now(),
        last_watch: Instant::now(),
        audio_complete: true,
    };
    capture.start_clock();
    for index in 0..capture.sources.len() {
        if !capture.sources[index].is_running() {
            let message = capture.sources[index].kind.lost_message().to_owned();
            capture.alert(MeetingAlertKind::DeviceLost, message);
        }
    }
    while !stop.load(Ordering::Acquire) {
        thread::sleep(TICK);
        capture.handle_faults();
        capture.watch_devices();
        capture.retry_lost();
        capture.announce_losses();
        capture.publish_sources();
        capture.mix(false);
        capture.housekeeping();
    }
    capture.mix(true);
    capture.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lasting_errors_close_a_stream() {
        assert!(is_fatal(cpal::ErrorKind::DeviceNotAvailable));
        assert!(is_fatal(cpal::ErrorKind::StreamInvalidated));
        assert!(!is_fatal(cpal::ErrorKind::Xrun));
        assert!(!is_fatal(cpal::ErrorKind::RealtimeDenied));
    }

    #[test]
    fn alerts_are_french() {
        assert!(SourceKind::Mic.lost_message().starts_with("Micro perdu"));
        assert_eq!(
            SourceKind::System.back_message("Haut-parleurs (Realtek)", false),
            "La capture du son du PC a repris sur « Haut-parleurs (Realtek) »."
        );
        assert_eq!(
            SourceKind::Mic.back_message("Casque", true),
            "La capture du micro a basculé sur « Casque »."
        );
        assert_eq!(
            SourceKind::Mic.silent_alert().0,
            MeetingAlertKind::MicSilent
        );
    }

    #[test]
    fn a_quick_switch_gives_one_back_alert() {
        let t0 = Instant::now();
        let mut notice = LossNotice::default();
        notice.lost(t0, Some("Casque".into()));
        // Une seconde perte avant le retour du périphérique garde la première heure.
        notice.lost(t0 + Duration::from_secs(1), Some("Autre".into()));
        assert!(!notice.due(t0 + Duration::from_millis(2_900)));
        // De retour sur un autre périphérique en moins de 3 s : un seul « a basculé sur ».
        assert!(notice.back("Haut-parleurs"));
        // Plus rien à annoncer.
        assert!(!notice.due(t0 + Duration::from_secs(10)));
    }

    #[test]
    fn a_lasting_loss_is_announced_once() {
        let t0 = Instant::now();
        let mut notice = LossNotice::default();
        notice.lost(t0, Some("Casque".into()));
        assert!(notice.due(t0 + SWITCH_GRACE));
        assert!(!notice.due(t0 + SWITCH_GRACE * 2));
        // Annoncée : le retour est « a repris sur », quel que soit le périphérique.
        assert!(!notice.back("Haut-parleurs"));
    }

    #[test]
    fn the_same_device_back_quickly_resumes() {
        let t0 = Instant::now();
        let mut notice = LossNotice::default();
        notice.lost(t0, Some("Casque".into()));
        assert!(!notice.back("Casque"));
        // Un périphérique qui ne s'est jamais ouvert a été annoncé tout de suite.
        let mut notice = LossNotice::default();
        notice.lost_announced(t0);
        assert!(!notice.due(t0 + SWITCH_GRACE));
        assert!(!notice.back("Micro"));
    }

    #[test]
    fn a_chosen_device_is_gone_when_it_leaves_the_list() {
        let listed = vec!["{a}".to_owned(), "{b}".to_owned()];
        assert!(!device_gone(Some("{a}"), Some(&listed)));
        assert!(device_gone(Some("{c}"), Some(&listed)));
        // Une énumération ratée, ou un périphérique par défaut (cpal le surveille), n'est
        // jamais déclaré disparu ici.
        assert!(!device_gone(Some("{c}"), None));
        assert!(!device_gone(None, Some(&listed)));
    }

    #[test]
    fn the_transcription_queue_is_bounded() {
        let mut backlog = Backlog::default();
        assert_eq!(backlog.admit(0), Admit::Send);
        assert_eq!(backlog.admit(MAX_PENDING - 1), Admit::Send);
        assert_eq!(backlog.admit(MAX_PENDING), Admit::Skip { warn: true });
        assert_eq!(backlog.admit(MAX_PENDING + 3), Admit::Skip { warn: false });
        // De nouveau de la place, mais le même débordement : pas de second avertissement.
        assert_eq!(backlog.admit(MAX_PENDING - 1), Admit::Send);
        assert_eq!(backlog.admit(MAX_PENDING), Admit::Skip { warn: false });
        // Une fois la file calmée, un nouveau débordement est annoncé.
        assert_eq!(backlog.admit(PENDING_CALM), Admit::Send);
        assert_eq!(backlog.admit(MAX_PENDING), Admit::Skip { warn: true });
        assert_eq!(backlog.skipped, 4);
    }
}
