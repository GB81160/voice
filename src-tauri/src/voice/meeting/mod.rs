//! Réunions (jalon 5) : le micro et le son du PC enregistrés côte
//! à côte, transcrits par blocs au fil de la réunion, gardés en FLAC et
//! résumés par le LLM local.
//!
//! - [`capture`] : les deux captures, le mixage, le fichier FLAC et les prises de parole
//!   coupées aux pauses ;
//! - [`transcriber`] : les prises de parole passées par `TranscriptionManager`,
//!   la dictée d'abord, puis un segment par phrase ;
//! - [`blocks`], [`sentences`], [`mixer`], [`flac`], [`format`] : les parties
//!   pures.
//!
//! Le texte des segments et du résumé ne va jamais dans les logs.

pub mod blocks;
pub mod capture;
pub mod flac;
pub mod format;
pub mod mixer;
pub mod sentences;
mod transcriber;

#[cfg(test)]
mod real_audio_tests;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Emitter, Manager};
use thiserror::Error;

use crate::voice::llm::LlmError;
use crate::voice::store::meetings::{self, MeetingInfo, MeetingSegment, SummaryState};
use crate::voice::store::{StoreError, VoiceStore};

/// Fréquence de l'audio mixé, du fichier FLAC et de la transcription.
pub const SAMPLE_RATE: u32 = 16_000;

pub const STATUS_EVENT: &str = "meeting-status";
pub const SEGMENT_EVENT: &str = "meeting-segment";
pub const ALERT_EVENT: &str = "meeting-alert";
pub const SUMMARY_EVENT: &str = "meeting-summary";
pub const UPDATED_EVENT: &str = "meetings-updated";

/// Un micro ou une sortie dont le son peut être enregistré.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingAudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingDevices {
    pub inputs: Vec<MeetingAudioDevice>,
    pub outputs: Vec<MeetingAudioDevice>,
}

/// La réunion en cours, s'il y en a une (aussi le contenu de `meeting-status`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingStatus {
    pub active: Option<ActiveMeeting>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ActiveMeeting {
    pub id: i64,
    pub elapsed_ms: i64,
    /// 0..1
    pub mic_level: f32,
    /// 0..1
    pub system_level: f32,
    /// Depuis combien de temps le micro est silencieux.
    pub mic_silent_ms: i64,
    pub system_silent_ms: i64,
    /// Prises de parole en attente de leur transcription.
    pub pending_blocks: i64,
    /// Le micro est ouvert (`false` jusqu'à son ouverture, et tant qu'il est perdu).
    pub mic_ok: bool,
    /// Le son du PC est capturé (même règle).
    pub system_ok: bool,
}

/// Contenu de `meeting-segment`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingSegmentEvent {
    pub meeting_id: i64,
    pub segment: MeetingSegment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum MeetingAlertKind {
    MicSilent,
    SystemSilent,
    DeviceLost,
    DeviceBack,
    /// Un passage n'aura pas de texte (son audio reste dans le fichier FLAC).
    TranscriptionGap,
}

/// Contenu de `meeting-alert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingAlert {
    pub meeting_id: i64,
    pub kind: MeetingAlertKind,
    pub message: String,
}

/// Contenu de `meeting-summary`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingSummaryEvent {
    pub meeting_id: i64,
    pub state: SummaryState,
}

/// Pourquoi une opération de réunion a échoué. Les messages s'affichent dans l'interface.
#[derive(Debug, Error)]
pub enum MeetingError {
    #[error("Une réunion est déjà en cours.")]
    AlreadyActive,
    #[error("Aucune réunion en cours.")]
    NotActive,
    #[error("Arrête d'abord la réunion en cours.")]
    StillActive,
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("Fichier audio de la réunion inaccessible : {0}")]
    Io(#[from] std::io::Error),
    #[error("Le fichier audio de la réunion est ouvert ailleurs (lecture en cours ?). Ferme-le puis réessaie : rien n'a été effacé.")]
    AudioLocked,
    #[error("Audio indisponible : {0}")]
    Audio(String),
    #[error("Impossible d'ouvrir le micro et le son du PC ({0}).")]
    NoDevice(String),
    #[error("Le modèle de mise en forme n'est pas installé : pas de résumé possible.")]
    LlmUnavailable,
    #[error("La transcription est vide : rien à résumer.")]
    EmptyTranscript,
    #[error("Résumé impossible : {0}")]
    Llm(#[from] LlmError),
}

/// Ce que les threads de la réunion en cours partagent avec les commandes.
pub(crate) struct Shared {
    pub id: i64,
    pub started: Instant,
    levels: Mutex<Levels>,
    pending: AtomicI64,
    mic_ok: AtomicBool,
    system_ok: AtomicBool,
}

#[derive(Default, Clone, Copy)]
struct Levels {
    mic: f32,
    system: f32,
    mic_silent_ms: i64,
    system_silent_ms: i64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn new(id: i64) -> Self {
        Self {
            id,
            started: Instant::now(),
            levels: Mutex::new(Levels::default()),
            pending: AtomicI64::new(0),
            mic_ok: AtomicBool::new(false),
            system_ok: AtomicBool::new(false),
        }
    }

    pub(crate) fn add_pending(&self, delta: i64) {
        self.pending.fetch_add(delta, Ordering::AcqRel);
    }

    /// Prises de parole envoyées et pas encore transcrites.
    pub(crate) fn pending(&self) -> i64 {
        self.pending.load(Ordering::Acquire).max(0)
    }

    /// Indique si le micro (`mic`) ou le son du PC est en cours de capture.
    pub(crate) fn set_ok(&self, mic: bool, ok: bool) {
        let flag = if mic { &self.mic_ok } else { &self.system_ok };
        flag.store(ok, Ordering::Release);
    }

    pub(crate) fn set_levels(
        &self,
        mic: f32,
        system: f32,
        mic_silent_ms: i64,
        system_silent_ms: i64,
    ) {
        *lock(&self.levels) = Levels {
            mic,
            system,
            mic_silent_ms,
            system_silent_ms,
        };
    }

    pub(crate) fn snapshot(&self) -> ActiveMeeting {
        let levels = *lock(&self.levels);
        ActiveMeeting {
            id: self.id,
            elapsed_ms: i64::try_from(self.started.elapsed().as_millis()).unwrap_or(i64::MAX),
            mic_level: levels.mic,
            system_level: levels.system,
            mic_silent_ms: levels.mic_silent_ms,
            system_silent_ms: levels.system_silent_ms,
            pending_blocks: self.pending(),
            mic_ok: self.mic_ok.load(Ordering::Acquire),
            system_ok: self.system_ok.load(Ordering::Acquire),
        }
    }
}

struct Session {
    shared: Arc<Shared>,
    capture: capture::CaptureHandle,
    transcriber: JoinHandle<()>,
}

/// Durée pendant laquelle la fermeture de Voice attend la transcription des dernières prises de parole.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);

/// Enregistre les réunions, une à la fois. Partagé comme état Tauri.
pub struct MeetingManager {
    app: AppHandle,
    store: Arc<VoiceStore>,
    /// `<app_data_dir>/meetings`.
    dir: PathBuf,
    active: Mutex<Option<Session>>,
}

fn emit_updated(app: &AppHandle) {
    let _ = app.emit(UPDATED_EVENT, ());
}

fn emit_summary(app: &AppHandle, meeting_id: i64, state: SummaryState) {
    let _ = app.emit(SUMMARY_EVENT, MeetingSummaryEvent { meeting_id, state });
}

/// Émet `meeting-alert` (le message est un texte de l'interface, jamais un texte dicté
/// ou transcrit).
pub(crate) fn emit_alert(
    app: &AppHandle,
    meeting_id: i64,
    kind: MeetingAlertKind,
    message: String,
) {
    tracing::info!(target: "voice::meeting", alerte = ?kind, "alerte de réunion");
    let _ = app.emit(
        ALERT_EVENT,
        MeetingAlert {
            meeting_id,
            kind,
            message,
        },
    );
}

/// Indique si une suppression ratée signifie qu'un autre programme garde le fichier ouvert
/// (`ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`, accès refusé).
fn is_locked(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(32 | 33))
}

/// Supprime le fichier FLAC d'une réunion ; un fichier déjà absent n'est pas une erreur.
fn remove_audio(path: Option<String>) -> Result<(), MeetingError> {
    let Some(path) = path else { return Ok(()) };
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) if is_locked(&e) => Err(MeetingError::AudioLocked),
        Err(e) => Err(e.into()),
    }
}

/// Supprime la réunion `id` : son fichier FLAC d'abord, puis ses lignes. Un fichier qui
/// ne peut pas être supprimé laisse la réunion telle qu'elle était.
fn delete_meeting(store: &VoiceStore, id: i64) -> Result<(), MeetingError> {
    let path = store
        .conn()
        .and_then(|conn| meetings::audio_path(&conn, id))?;
    remove_audio(path)?;
    let conn = store.conn()?;
    meetings::delete(&conn, id)?;
    Ok(())
}

/// Supprime le fichier FLAC de la réunion `id`, puis l'oublie ; la transcription
/// reste. Un fichier qui ne peut pas être supprimé laisse la réunion telle qu'elle était.
fn delete_meeting_audio(store: &VoiceStore, id: i64) -> Result<(), MeetingError> {
    let path = store
        .conn()
        .and_then(|conn| meetings::audio_path(&conn, id))?;
    remove_audio(path)?;
    let conn = store.conn()?;
    meetings::clear_audio(&conn, id)?;
    Ok(())
}

fn llm_available(app: &AppHandle) -> bool {
    crate::voice::llm::manager(app).is_some_and(|llm| llm.is_available())
}

impl MeetingManager {
    /// Le gestionnaire, avec les réunions qu'un Voice planté a laissées en cours fermées.
    pub fn new(app: &AppHandle, store: Arc<VoiceStore>, dir: PathBuf) -> Self {
        match store.conn().and_then(|conn| meetings::close_orphans(&conn)) {
            Ok(0) => {}
            Ok(closed) => {
                tracing::warn!(target: "voice::meeting", reunions = closed, "réunions interrompues refermées");
            }
            Err(e) => {
                tracing::error!(target: "voice::meeting", erreur = %e, "réunions interrompues non refermées");
            }
        }
        Self {
            app: app.clone(),
            store,
            dir,
            active: Mutex::new(None),
        }
    }

    pub fn store(&self) -> &Arc<VoiceStore> {
        &self.store
    }

    pub fn devices() -> Result<MeetingDevices, MeetingError> {
        capture::list_devices()
    }

    /// Démarre une réunion sur `input` et le son de `output` (`None` : les
    /// périphériques par défaut de Windows).
    pub fn start(
        &self,
        input: Option<String>,
        output: Option<String>,
        title: Option<String>,
    ) -> Result<MeetingInfo, MeetingError> {
        let mut active = lock(&self.active);
        if active.is_some() {
            return Err(MeetingError::AlreadyActive);
        }
        let started_at = crate::voice::store::now_ms();
        let title = title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| format::default_title(&format::local_time(started_at)));
        let meeting = {
            let conn = self.store.conn()?;
            meetings::create(&conn, &title, started_at, None)?
        };
        let id = meeting.id;
        let flac_path = self.dir.join(format!("{id}.flac"));
        {
            let conn = self.store.conn()?;
            meetings::set_audio_path(&conn, id, Some(&flac_path.to_string_lossy()))?;
        }

        // Le modèle se charge pendant l'enregistrement du premier bloc.
        if let Some(tm) = self
            .app
            .try_state::<Arc<crate::managers::transcription::TranscriptionManager>>()
        {
            tm.initiate_model_load(false);
        }

        let shared = Arc::new(Shared::new(id));
        let (jobs_tx, jobs_rx) = mpsc::channel();
        let started = capture::start(capture::CaptureSetup {
            app: self.app.clone(),
            shared: Arc::clone(&shared),
            input,
            output,
            flac_path: flac_path.clone(),
            jobs: jobs_tx,
        });
        let capture = match started {
            Ok(capture) => capture,
            Err(e) => {
                tracing::warn!(target: "voice::meeting", erreur = %e, "réunion non démarrée");
                self.discard(id);
                return Err(e);
            }
        };

        let app = self.app.clone();
        let store = Arc::clone(&self.store);
        let worker_shared = Arc::clone(&shared);
        let spawned = thread::Builder::new()
            .name(format!("voice-meeting-asr-{id}"))
            .spawn(move || transcriber::run(&app, &store, &worker_shared, &jobs_rx));
        let transcriber = match spawned {
            Ok(handle) => handle,
            Err(e) => {
                // Rien n'a été transcrit et presque rien enregistré : la
                // réunion disparaît, comme quand les périphériques ne s'ouvrent pas.
                tracing::error!(target: "voice::meeting", erreur = %e, "fil de transcription impossible, réunion annulée");
                let _ = capture.stop();
                self.discard(id);
                return Err(MeetingError::Audio(e.to_string()));
            }
        };

        tracing::info!(target: "voice::meeting", reunion = id, "réunion démarrée");
        *active = Some(Session {
            shared,
            capture,
            transcriber,
        });
        drop(active);
        emit_updated(&self.app);
        Ok(self
            .store
            .conn()
            .and_then(|conn| meetings::get(&conn, id))?)
    }

    /// Retire une réunion qui n'a pas pu démarrer (ligne et fichier FLAC).
    fn discard(&self, id: i64) {
        if let Err(e) = delete_meeting(&self.store, id) {
            tracing::warn!(target: "voice::meeting", reunion = id, erreur = %e, "réunion avortée non effacée");
            if let Ok(conn) = self.store.conn() {
                let _ = meetings::finish(&conn, id, 0);
            }
        }
    }

    /// Arrête la réunion en cours. Ses dernières prises de parole sont encore transcrites
    /// en arrière-plan, puis le résumé se lance quand le LLM est là.
    pub fn stop(&self) -> Result<MeetingInfo, MeetingError> {
        let session = lock(&self.active).take().ok_or(MeetingError::NotActive)?;
        // Le thread de transcription finit de lui-même.
        self.end(&session.shared, session.capture, true)
    }

    fn end(
        &self,
        shared: &Shared,
        capture: capture::CaptureHandle,
        summarize: bool,
    ) -> Result<MeetingInfo, MeetingError> {
        let id = shared.id;
        // Demandé avant l'arrêt de la capture : l'arrêt termine le transcripteur, qui
        // lit cet état pour lancer le résumé une fois sa dernière prise de parole traitée.
        if summarize && llm_available(&self.app) {
            let conn = self.store.conn()?;
            meetings::set_summary_state(&conn, id, SummaryState::Pending)?;
        }
        let outcome = capture.stop();
        let duration_ms = outcome.as_ref().map_or_else(
            || i64::try_from(shared.started.elapsed().as_millis()).unwrap_or(0),
            |o| o.duration_ms,
        );
        if outcome.as_ref().is_some_and(|o| !o.audio_complete) {
            tracing::warn!(target: "voice::meeting", reunion = id, "fichier audio incomplet");
        }
        let info = {
            let conn = self.store.conn()?;
            let info = meetings::finish(&conn, id, duration_ms)?;
            meetings::get(&conn, id).unwrap_or(info)
        };
        if info.summary_state == SummaryState::Pending {
            emit_summary(&self.app, id, SummaryState::Pending);
        }
        tracing::info!(target: "voice::meeting", reunion = id, duree_ms = duration_ms, "réunion arrêtée");
        let _ = self.app.emit(STATUS_EVENT, MeetingStatus { active: None });
        emit_updated(&self.app);
        Ok(info)
    }

    pub fn status(&self) -> MeetingStatus {
        MeetingStatus {
            active: lock(&self.active)
                .as_ref()
                .map(|session| session.shared.snapshot()),
        }
    }

    fn ensure_not_active(&self, id: i64) -> Result<(), MeetingError> {
        if lock(&self.active)
            .as_ref()
            .is_some_and(|session| session.shared.id == id)
        {
            return Err(MeetingError::StillActive);
        }
        Ok(())
    }

    /// Supprime la réunion : son fichier FLAC d'abord, puis ses segments, son résumé
    /// et sa ligne.
    pub fn delete(&self, id: i64) -> Result<(), MeetingError> {
        self.ensure_not_active(id)?;
        delete_meeting(&self.store, id)?;
        tracing::info!(target: "voice::meeting", reunion = id, "réunion effacée");
        emit_updated(&self.app);
        Ok(())
    }

    /// Supprime seulement le fichier FLAC ; la transcription reste.
    pub fn delete_audio(&self, id: i64) -> Result<(), MeetingError> {
        self.ensure_not_active(id)?;
        delete_meeting_audio(&self.store, id)?;
        tracing::info!(target: "voice::meeting", reunion = id, "audio de la réunion effacé");
        emit_updated(&self.app);
        Ok(())
    }

    /// Arrête une réunion en cours quand Voice se ferme, pour que son fichier FLAC soit
    /// complet (pas de résumé : Voice s'en va).
    /// La transcription de ses dernières prises de parole dispose au plus de [`SHUTDOWN_WAIT`] ;
    /// ce qui reste n'a pas de texte (l'audio est dans le fichier FLAC).
    pub fn shutdown(&self) {
        let Some(Session {
            shared,
            capture,
            transcriber,
        }) = lock(&self.active).take()
        else {
            return;
        };
        if let Err(e) = self.end(&shared, capture, false) {
            tracing::warn!(target: "voice::meeting", erreur = %e, "réunion mal refermée à la sortie");
        }
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        while !transcriber.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        if transcriber.is_finished() {
            let _ = transcriber.join();
        } else {
            tracing::warn!(target: "voice::meeting", reunion = shared.id, enonces = shared.pending(), "énoncés non transcrits à la sortie de Voice");
        }
    }
}

/// Résume la réunion `id` avec le LLM local et enregistre le résumé. Émet
/// `meeting-summary` au début et à la fin.
pub async fn summarize(
    app: &AppHandle,
    store: &VoiceStore,
    id: i64,
) -> Result<String, MeetingError> {
    let llm = crate::voice::llm::manager(app).filter(crate::voice::llm::LlmManager::is_available);
    let transcript = {
        let conn = store.conn()?;
        format::transcript(&meetings::segments(&conn, id)?)
    };
    let Some(llm) = llm else {
        let conn = store.conn()?;
        if meetings::get(&conn, id)?.summary_state == SummaryState::Pending {
            meetings::set_summary_state(&conn, id, SummaryState::None)?;
            drop(conn);
            emit_summary(app, id, SummaryState::None);
        }
        return Err(MeetingError::LlmUnavailable);
    };
    if transcript.is_empty() {
        store
            .conn()
            .and_then(|conn| meetings::set_summary_state(&conn, id, SummaryState::None))?;
        emit_summary(app, id, SummaryState::None);
        emit_updated(app);
        return Err(MeetingError::EmptyTranscript);
    }

    store
        .conn()
        .and_then(|conn| meetings::set_summary_state(&conn, id, SummaryState::Pending))?;
    emit_summary(app, id, SummaryState::Pending);
    tracing::info!(target: "voice::meeting", reunion = id, caracteres = transcript.chars().count(), "résumé demandé");

    let result = crate::voice::llm::summary::summarize_meeting(&llm, &transcript).await;
    match result {
        Ok(summary) => {
            store
                .conn()
                .and_then(|conn| meetings::set_summary(&conn, id, &summary))?;
            tracing::info!(target: "voice::meeting", reunion = id, "résumé prêt");
            emit_summary(app, id, SummaryState::Ready);
            emit_updated(app);
            Ok(summary)
        }
        Err(e) => {
            tracing::warn!(target: "voice::meeting", reunion = id, erreur = %e, "résumé en échec");
            if let Ok(conn) = store.conn() {
                let _ = meetings::set_summary_state(&conn, id, SummaryState::Failed);
            }
            emit_summary(app, id, SummaryState::Failed);
            emit_updated(app);
            Err(e.into())
        }
    }
}

/// Crée le `MeetingManager` (une fois `VoiceStore` dans l'état de Tauri).
pub fn init(app: &AppHandle) {
    let Some(store) = app
        .try_state::<Arc<VoiceStore>>()
        .map(|s| Arc::clone(s.inner()))
    else {
        tracing::error!(target: "voice::meeting", "base Voice absente : réunions indisponibles");
        return;
    };
    let dir = match crate::portable::app_data_dir(app) {
        Ok(dir) => dir.join("meetings"),
        Err(e) => {
            tracing::error!(target: "voice::meeting", erreur = %e, "dossier de données introuvable : réunions indisponibles");
            return;
        }
    };
    // Le protocole asset n'autorise rien par défaut (tauri.conf.json) : on
    // ouvre seulement le dossier des réunions, résolu à l'exécution pour
    // couvrir aussi le mode portable, afin que l'interface relise les FLAC.
    if let Err(e) = app.asset_protocol_scope().allow_directory(&dir, true) {
        tracing::error!(target: "voice::meeting", erreur = %e, "lecture des enregistrements de réunion impossible");
    }
    app.manage(Arc::new(MeetingManager::new(app, store, dir)));
}

/// Arrête une réunion en cours quand Voice se ferme.
pub fn shutdown(app: &AppHandle) {
    if let Some(manager) = app.try_state::<Arc<MeetingManager>>() {
        manager.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_names_serialize_as_expected() {
        assert_eq!(
            serde_json::to_value(MeetingAlertKind::DeviceLost).unwrap(),
            "deviceLost"
        );
        assert_eq!(
            serde_json::to_value(MeetingAlertKind::MicSilent).unwrap(),
            "micSilent"
        );
        assert_eq!(
            serde_json::to_value(MeetingAlertKind::TranscriptionGap).unwrap(),
            "transcriptionGap"
        );
        assert_eq!(
            serde_json::to_value(SummaryState::Pending).unwrap(),
            "pending"
        );
        let status = MeetingStatus {
            active: Some(Shared::new(7).snapshot()),
        };
        let json = serde_json::to_value(&status).unwrap();
        let active = &json["active"];
        for key in [
            "id",
            "elapsedMs",
            "micLevel",
            "systemLevel",
            "micSilentMs",
            "systemSilentMs",
            "pendingBlocks",
            "micOk",
            "systemOk",
        ] {
            assert!(active.get(key).is_some(), "{key} manquant");
        }
        assert_eq!(
            serde_json::to_value(MeetingStatus { active: None }).unwrap()["active"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn pending_blocks_never_go_negative() {
        let shared = Shared::new(1);
        shared.add_pending(2);
        shared.add_pending(-3);
        assert_eq!(shared.snapshot().pending_blocks, 0);
        shared.set_levels(0.5, 0.25, 1_000, 0);
        let snapshot = shared.snapshot();
        assert!((snapshot.mic_level - 0.5).abs() < f32::EPSILON);
        assert_eq!(snapshot.mic_silent_ms, 1_000);
        // Une source n'est pas ok tant qu'elle n'est pas ouverte.
        assert!(!snapshot.mic_ok && !snapshot.system_ok);
        shared.set_ok(true, true);
        let snapshot = shared.snapshot();
        assert!(snapshot.mic_ok && !snapshot.system_ok);
        shared.set_ok(true, false);
        assert!(!shared.snapshot().mic_ok);
    }

    /// Un stockage avec une réunion dont le fichier FLAC existe.
    fn meeting_with_audio(dir: &std::path::Path) -> (VoiceStore, i64, PathBuf) {
        let store = VoiceStore::open(&dir.join("voice.db")).unwrap();
        let audio = dir.join("1.flac");
        std::fs::write(&audio, b"fLaC").unwrap();
        let id = {
            let conn = store.conn().unwrap();
            meetings::create(&conn, "Point", 0, Some(&audio.to_string_lossy()))
                .unwrap()
                .id
        };
        (store, id, audio)
    }

    #[test]
    fn deleting_removes_the_file_then_the_rows() {
        let dir = tempfile::tempdir().unwrap();
        let (store, id, audio) = meeting_with_audio(dir.path());
        delete_meeting_audio(&store, id).unwrap();
        assert!(!audio.exists());
        let conn = store.conn().unwrap();
        assert_eq!(meetings::audio_path(&conn, id).unwrap(), None);
        drop(conn);
        delete_meeting(&store, id).unwrap();
        let conn = store.conn().unwrap();
        assert!(meetings::get(&conn, id).is_err());
    }

    /// Un fichier qu'un autre programme garde ouvert (sans partage de suppression) arrête la
    /// suppression avant que la base soit touchée.
    #[cfg(windows)]
    #[test]
    fn a_locked_file_leaves_the_meeting_untouched() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (store, id, audio) = meeting_with_audio(dir.path());
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&audio)
            .unwrap();
        assert!(matches!(
            delete_meeting(&store, id),
            Err(MeetingError::AudioLocked)
        ));
        assert!(matches!(
            delete_meeting_audio(&store, id),
            Err(MeetingError::AudioLocked)
        ));
        {
            let conn = store.conn().unwrap();
            let info = meetings::get(&conn, id).unwrap();
            assert!(info.has_audio);
            assert!(meetings::audio_path(&conn, id).unwrap().is_some());
        }
        drop(held);
        delete_meeting(&store, id).unwrap();
        assert!(!audio.exists());
    }

    #[test]
    fn removing_audio_tolerates_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("3.flac");
        std::fs::write(&path, b"fLaC").unwrap();
        remove_audio(Some(path.to_string_lossy().into_owned())).unwrap();
        assert!(!path.exists());
        remove_audio(Some(path.to_string_lossy().into_owned())).unwrap();
        remove_audio(None).unwrap();
    }
}
