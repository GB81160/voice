use crate::audio_feedback::{play_feedback_sound, play_feedback_sound_blocking, SoundType};
use crate::audio_toolkit::VadPolicy;
use crate::managers::audio::{recording_notice_code, AudioRecordingManager};
use crate::managers::history::HistoryManager;
use crate::managers::model::ModelManager;
use crate::managers::transcription::policy::{live_decode, LiveDecode, ModelTraits};
use crate::managers::transcription::StreamWorkKind;
use crate::managers::transcription::{Transcription, TranscriptionManager};
use crate::notices::{self, Notice, NoticeCode, NoticeSource};
use crate::settings::{get_settings, OverlayStyle};
use crate::shortcut;
use crate::tray::{set_tray_state, TrayIconState};
use crate::utils::{
    self, show_processing_overlay, show_recording_overlay, show_transcribing_overlay,
};
use crate::TranscriptionCoordinator;
use log::{debug, error, warn};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_specta::Event;

/// Manière dont une dictée s'est terminée.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptionOutcome {
    /// Le texte a été saisi.
    Typed,
    /// Rien n'a été entendu, donc rien n'a été saisi.
    Empty,
    /// Le micro n'a envoyé que du silence numérique (par exemple, coupé).
    Silent,
    /// La transcription ou le collage a échoué.
    Failed,
}

/// Émis quand une dictée se termine (pas sur annulation) ; le premier lancement s'en sert pour mesurer la vitesse.
#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
pub struct TranscriptionCompleteEvent {
    pub outcome: TranscriptionOutcome,
    pub audio_seconds: f64,
    pub wait_seconds: f64,
}

fn emit_transcription_complete(
    app: &AppHandle,
    outcome: TranscriptionOutcome,
    sample_count: usize,
    stop_time: Instant,
) {
    let event = TranscriptionCompleteEvent {
        outcome,
        audio_seconds: sample_count as f64
            / crate::audio_toolkit::constants::WHISPER_SAMPLE_RATE as f64,
        wait_seconds: stop_time.elapsed().as_secs_f64(),
    };
    if let Err(e) = event.emit(app) {
        warn!("Failed to emit transcription complete: {e}");
    }
}

/// Rien à saisir : `Silent` si le micro n'a envoyé que des zéros, sinon `Empty`.
fn empty_outcome(input_silent: bool) -> TranscriptionOutcome {
    if input_silent {
        TranscriptionOutcome::Silent
    } else {
        TranscriptionOutcome::Empty
    }
}

/// Termine une dictée qui n'a rien à saisir. Un micro qui n'a envoyé que du
/// silence numérique (coupé, ou mauvais périphérique par défaut) déclenche une
/// notification, pour qu'on ne croie pas que le modèle a raté la parole (#1899).
fn finish_without_text(
    app: &AppHandle,
    input_silent: bool,
    sample_count: usize,
    stop_time: Instant,
) {
    if input_silent {
        warn!("The microphone sent only digital silence; nothing was transcribed");
        notices::raise(
            app,
            Notice::new(NoticeCode::MicrophoneSilent, NoticeSource::Dictation),
        );
    } else {
        utils::hide_recording_overlay(app);
    }
    set_tray_state(app, TrayIconState::Idle);
    emit_transcription_complete(app, empty_outcome(input_silent), sample_count, stop_time);
}

const CANCELLATION_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Incrémenté à chaque session d'enregistrement, pour qu'un collage tardif d'une
/// session précédente ne réinitialise pas la zone de notification ni ne masque
/// la barre flottante d'une session plus récente.
static RECORDING_SESSION: AtomicU64 = AtomicU64::new(0);

/// Garde de destruction qui termine le pipeline de transcription, y compris le
/// déchargement immédiat du modèle en cas de sortie anticipée.
struct FinishGuard(AppHandle, Arc<TranscriptionManager>);
impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.1.maybe_unload_immediately("transcription session");
        if let Some(c) = self.0.try_state::<TranscriptionCoordinator>() {
            c.notify_processing_finished();
        }
    }
}

// Trait des actions de raccourci
pub trait ShortcutAction: Send + Sync {
    fn start(&self, app: &AppHandle, binding_id: &str, shortcut_str: &str);
    fn stop(&self, app: &AppHandle, binding_id: &str, shortcut_str: &str);
}

// Action de transcription. Voice : le nettoyage ne dépend plus du raccourci
// (il suit le niveau choisi dans Style), donc les deux raccourcis de dictée le partagent.
struct TranscribeAction;

async fn complete_unless_cancelled<F, C>(operation: F, is_cancelled: C) -> Option<F::Output>
where
    F: Future,
    C: Fn() -> bool,
{
    tokio::pin!(operation);

    loop {
        if is_cancelled() {
            return None;
        }

        if let Ok(result) =
            tokio::time::timeout(CANCELLATION_POLL_INTERVAL, operation.as_mut()).await
        {
            return Some(result);
        }
    }
}

fn should_use_streaming_overlay(style: OverlayStyle, is_streaming: bool) -> bool {
    style == OverlayStyle::Live && is_streaming
}

pub(crate) struct ProcessedTranscription {
    pub post_processed_text: Option<String>,
    pub post_process_prompt: Option<String>,
    /// `final_text` est la transcription brute, car le post-traitement a échoué.
    pub post_process_failed: bool,
}

/// Voice : le pipeline local (snippets, dictionnaire, nettoyage LLM) pour un
/// fichier transcrit. `post_process` à false garde la transcription telle quelle.
pub(crate) async fn process_transcription_output(
    app: &AppHandle,
    transcription: &str,
    post_process: bool,
) -> ProcessedTranscription {
    if !post_process {
        return ProcessedTranscription {
            post_processed_text: None,
            post_process_prompt: None,
            post_process_failed: false,
        };
    }
    let dictation =
        crate::voice::pipeline::finish_dictation(app, transcription, None, false, || {}).await;
    ProcessedTranscription {
        post_processed_text: (dictation.final_text != transcription)
            .then_some(dictation.final_text),
        post_process_prompt: None,
        post_process_failed: dictation.cleanup_failed,
    }
}

/// Voice : appelé par le coordinateur juste avant de lancer un enregistrement,
/// pour indiquer s'il s'agit d'une instruction du mode Commande (Ctrl+Win+Shift).
pub fn set_session_command(command: bool) {
    crate::voice::pipeline::set_next_command(command);
}

/// Voice : Shift a rejoint Ctrl+Win pendant l'enregistrement qu'il a lancé ;
/// l'enregistrement devient une instruction du mode Commande.
pub fn upgrade_to_command_mode(app: &AppHandle) {
    if crate::voice::pipeline::upgrade_to_command(app) {
        crate::overlay::refresh_bar_command_mode(app);
    }
}

/// Durée de `sample_count` échantillons de parole, en millisecondes.
fn speech_ms(sample_count: usize) -> u64 {
    let rate = u64::from(crate::audio_toolkit::constants::WHISPER_SAMPLE_RATE);
    (sample_count as u64).saturating_mul(1000) / rate.max(1)
}

impl ShortcutAction for TranscribeAction {
    fn start(&self, app: &AppHandle, binding_id: &str, _shortcut_str: &str) {
        let start_time = Instant::now();
        crate::timing::shortcut_pressed();
        debug!("TranscribeAction::start called for binding: {}", binding_id);

        // Charge le modèle en arrière-plan
        let tm = app.state::<Arc<TranscriptionManager>>();
        let rm = app.state::<Arc<AudioRecordingManager>>();

        // Charge le modèle ASR et le modèle VAD en parallèle
        let kickoff_started = Instant::now();
        // Une sélection vide n'a rien à charger ; la vérification ci-dessous le signale.
        let selected_model = get_settings(app).selected_model;
        let load_started = !selected_model.is_empty() && tm.initiate_model_load(true);
        let rm_clone = Arc::clone(&rm);
        std::thread::spawn(move || {
            if let Err(e) = rm_clone.preload_vad() {
                debug!("VAD pre-load failed: {}", e);
            }
        });
        let kickoff_elapsed = kickoff_started.elapsed();

        // N'ouvre pas le micro si rien ne peut transcrire l'enregistrement. Un
        // chargement lancé ci-dessus signale son propre échec ; un chargement déjà en cours, non.
        if !tm.is_model_loaded() {
            if selected_model.is_empty() {
                warn!("Not starting recording: no model is selected");
                tm.raise_no_model_selected();
                return;
            }
            if let Err(e) = app
                .state::<Arc<ModelManager>>()
                .get_model_path(&selected_model)
            {
                warn!("Not starting recording: no model can transcribe it ({})", e);
                if !load_started {
                    tm.raise_model_load_failed(&selected_model, &e);
                }
                return;
            }
        }

        let binding_id = binding_id.to_string();
        RECORDING_SESSION.fetch_add(1, Ordering::SeqCst);
        let tray_started = Instant::now();
        set_tray_state(app, TrayIconState::Recording);
        let tray_elapsed = tray_started.elapsed();

        // Récupère le mode du micro pour déterminer le moment du retour sonore
        let plan_started = Instant::now();
        let settings = get_settings(app);
        let is_always_on = settings.always_on_microphone;

        let selected_model_info = app
            .state::<Arc<ModelManager>>()
            .get_model_info(&settings.selected_model);

        // Utilise la capacité du modèle exposée à l'app comme source unique, avant
        // l'enregistrement, pour décider du streaming en direct. Une prise en charge
        // inconnue vaut false tant que la découverte ou le chargement n'a pas mis à jour
        // le registre des modèles.
        let model_supports_streaming = selected_model_info
            .as_ref()
            .map(|m| m.supports_streaming)
            .unwrap_or(false);
        let vad_policy = if !settings.vad_enabled {
            VadPolicy::Disabled
        } else if model_supports_streaming {
            VadPolicy::Streaming
        } else {
            VadPolicy::Offline
        };
        // Avant le chargement du modèle, on ignore s'il garde sa précision sur un
        // audio long, donc on suppose que non : le worker redécide avec le modèle
        // chargé, et une mauvaise supposition ne coûte qu'un worker inactif.
        let expected_model = ModelTraits {
            streaming: model_supports_streaming,
            long_form: false,
        };
        if live_decode(expected_model, settings.long_form_chunking) != LiveDecode::None {
            tm.start_stream();
        }
        let plan_elapsed = plan_started.elapsed();

        // Le dimensionnement de la barre flottante suit la même capacité annoncée. Un
        // modèle qui ne fait pas de streaming (ou dont la capacité n'est pas encore
        // connue) reçoit la pastille compacte plutôt qu'une fenêtre live transparente
        // surdimensionnée.
        // Voice : note l'app au premier plan (ton), le drapeau du mode Commande (barre)
        // et lance la lecture de la sélection et le préchauffage du LLM pendant que
        // l'utilisateur parle.
        crate::voice::pipeline::begin(app);

        let overlay_started = Instant::now();
        match settings.overlay_style {
            OverlayStyle::Live if model_supports_streaming => utils::show_streaming_overlay(app),
            OverlayStyle::Live | OverlayStyle::Minimal => show_recording_overlay(app),
            OverlayStyle::None => {} // show_overlay_state ne fait rien sur None de toute façon
        }
        // Tout ce qui précède s'exécute avant que la capture puisse commencer, donc
        // chaque span ici s'ajoute à la latence entre l'appui et la capture.
        debug!(
            "start-path pre-recording steps: model_kickoff={:?} tray={:?} settings+stream_plan={:?} overlay={:?}",
            kickoff_elapsed,
            tray_elapsed,
            plan_elapsed,
            overlay_started.elapsed()
        );
        debug!("Microphone mode - always_on: {}", is_always_on);

        let mut recording_error: Option<anyhow::Error> = None;
        let recording_start_time = Instant::now();
        match rm.try_start_recording(&binding_id, vad_policy) {
            Ok(readiness) => {
                debug!(
                    "Recording request accepted in {:?}; waiting for first microphone samples",
                    recording_start_time.elapsed()
                );
                let generation = readiness.generation();
                let app_clone = app.clone();
                let rm_clone = Arc::clone(&rm);
                std::thread::spawn(move || {
                    if !readiness.wait() {
                        debug!("Microphone readiness wait ended without receiving samples");
                        return;
                    }

                    // Point d'accroche de prévisualisation, réservé au développement, pour évaluer
                    // la brève animation d'armement sur du matériel qui démarre normalement trop
                    // vite pour la rendre visible.
                    #[cfg(debug_assertions)]
                    if let Ok(delay_ms) = std::env::var("VOICE_DEBUG_MIC_READY_DELAY_MS")
                        .unwrap_or_default()
                        .parse::<u64>()
                    {
                        let delay_ms = delay_ms.min(10_000);
                        if delay_ms > 0 {
                            debug!("Delaying microphone-ready cue by {delay_ms}ms for UI preview");
                            std::thread::sleep(Duration::from_millis(delay_ms));
                        }
                    }

                    if !rm_clone.is_recording_readiness_current(generation) {
                        debug!("Microphone became ready for an inactive recording");
                        return;
                    }

                    debug!("Microphone is receiving samples; recording is ready");
                    crate::timing::recording_active();
                    utils::emit_recording_ready(&app_clone);

                    // Le son de démarrage signale que tout est prêt : il doit donc suivre le
                    // premier vrai callback d'entrée plutôt que Stream::play() ou un délai
                    // fixe. La fonction rend la main immédiatement quand le retour sonore
                    // est désactivé ; la coupure du son suit le même point de disponibilité.
                    if rm_clone.is_recording_readiness_current(generation) {
                        play_feedback_sound_blocking(&app_clone, SoundType::Start);
                    }
                    if rm_clone.is_recording_readiness_current(generation) {
                        rm_clone.apply_mute();
                    }
                });
            }
            Err(e) => {
                // La notification affiche un résumé en français ; la cause complète part dans le journal.
                warn!("Failed to start recording: {:#}", e);
                recording_error = Some(e);
            }
        }

        if recording_error.is_none() {
            // Enregistre dynamiquement le raccourci d'annulation dans une tâche séparée pour éviter un interblocage
            shortcut::register_cancel_shortcut(app);
        } else {
            // Le démarrage a échoué (par exemple, permissions du micro bloquées).
            // Rétablit l'état de l'interface pour ne pas rester bloqué sur la barre d'enregistrement.
            tm.cancel_stream();
            set_tray_state(app, TrayIconState::Idle);
            if let Some(err) = recording_error {
                notices::raise(
                    app,
                    Notice::new(recording_notice_code(&err), NoticeSource::Dictation)
                        .with_detail(crate::voice::error_text::recording(&err)),
                );
            }
        }

        debug!(
            "TranscribeAction::start completed in {:?}",
            start_time.elapsed()
        );
    }

    fn stop(&self, app: &AppHandle, binding_id: &str, _shortcut_str: &str) {
        // Empêche un micro lent d'émettre un événement « prêt » ou le son de démarrage
        // après que l'utilisateur a déjà demandé l'arrêt.
        app.state::<Arc<AudioRecordingManager>>()
            .invalidate_recording_readiness();

        // Désenregistre le raccourci d'annulation quand la transcription s'arrête
        shortcut::unregister_cancel_shortcut(app);

        let stop_time = Instant::now();
        crate::timing::stop_requested();
        debug!("TranscribeAction::stop called for binding: {}", binding_id);

        let ah = app.clone();
        let rm = Arc::clone(&app.state::<Arc<AudioRecordingManager>>());
        let tm = Arc::clone(&app.state::<Arc<TranscriptionManager>>());
        let hm = Arc::clone(&app.state::<Arc<HistoryManager>>());

        set_tray_state(app, TrayIconState::Transcribing);
        // L'arrêt doit donner un retour visuel immédiat. Le streaming en direct peut
        // garder le grand panneau, mais il passe quand même de l'écoute à un
        // indicateur de travail pendant la finalisation du flux. Les chemins sans
        // streaming utilisent la pastille compacte de transcription (None ne fait rien dans show_*).
        let style = get_settings(app).overlay_style;
        // Capturé avant de finaliser le flux, pour que chaque état de travail ultérieur
        // vise la même barre flottante que celle affichée pour cette transcription.
        let use_streaming_overlay = should_use_streaming_overlay(style, tm.is_streaming());
        if use_streaming_overlay {
            tm.emit_stream_working(StreamWorkKind::Transcribing);
        } else {
            show_transcribing_overlay(app);
        }

        // Rétablit le son avant de jouer le retour sonore, pour que le son d'arrêt soit audible
        rm.remove_mute();

        // Joue le retour sonore de fin d'enregistrement
        play_feedback_sound(app, SoundType::Stop);

        let binding_id = binding_id.to_string(); // Clone binding_id pour la tâche asynchrone
                                                 // Voice : la session ouverte par `start` (app au premier plan, mode Commande).
        let session = crate::voice::pipeline::take();
        let press_enter_enabled = get_settings(app).press_enter_command;
        let cancel_generation = rm.cancel_generation();

        tauri::async_runtime::spawn(async move {
            let _guard = FinishGuard(ah.clone(), Arc::clone(&tm));
            debug!(
                "Starting async transcription task for binding: {}",
                binding_id
            );

            let stop_recording_time = Instant::now();
            if let Some(samples) = rm.stop_recording(&binding_id, cancel_generation) {
                // Lu maintenant : à la fin de la transcription, une autre prise
                // l'aura peut-être remplacé.
                let input_silent = rm.last_input_silent();
                debug!(
                    "Recording stopped and samples retrieved in {:?}, sample count: {}",
                    stop_recording_time.elapsed(),
                    samples.len()
                );

                if rm.was_cancelled_since(cancel_generation) {
                    debug!("Transcription operation cancelled after recording stop");
                    tm.cancel_stream();
                    utils::hide_recording_overlay(&ah);
                    set_tray_state(&ah, TrayIconState::Idle);
                    return;
                }

                if samples.is_empty() {
                    debug!("Recording produced no audio samples; skipping persistence");
                    // Démonte tout worker de streaming pour que son canal ne fuie pas
                    // et ne bloque pas le prochain start_stream.
                    tm.cancel_stream();
                    finish_without_text(&ah, input_silent, 0, stop_time);
                } else {
                    // Voice : l'audio reste en mémoire ; aucun WAV n'est écrit et
                    // l'historique ne garde que le texte.
                    let sample_count = samples.len();

                    // Le résultat du décodage en direct quand il en a un (tout l'audio
                    // lui a déjà été fourni), sinon un passage par lots sur les échantillons.
                    // Une annulation remonte comme une erreur, donc elle ne lance jamais
                    // de passage par lots.
                    let transcription_time = Instant::now();
                    let transcription_result = tm.transcribe_recording(samples);

                    if rm.was_cancelled_since(cancel_generation) {
                        debug!("Transcription operation cancelled before output handling");
                        utils::hide_recording_overlay(&ah);
                        set_tray_state(&ah, TrayIconState::Idle);
                        return;
                    }

                    match transcription_result {
                        Ok(Transcription {
                            text: transcription,
                            language,
                        }) => {
                            debug!(
                                "Transcription completed in {:?}: '{}'",
                                transcription_time.elapsed(),
                                utils::redact_text(&transcription)
                            );

                            let show_formatting = || {
                                if use_streaming_overlay {
                                    tm.emit_stream_working(StreamWorkKind::Polishing);
                                } else {
                                    show_processing_overlay(&ah);
                                }
                            };
                            let is_command = session.as_ref().is_some_and(|s| s.command);
                            let app_exe = session.as_ref().and_then(|s| s.app_exe.clone());

                            // Voice : mode Commande, l'instruction part au
                            // LLM avec la sélection ; rien n'est collé en cas d'échec.
                            let (final_text, cleanup_failed, press_enter) = if is_command {
                                show_formatting();
                                let Some(answer) = complete_unless_cancelled(
                                    crate::voice::pipeline::run_command(
                                        &ah,
                                        &transcription,
                                        session,
                                    ),
                                    || rm.was_cancelled_since(cancel_generation),
                                )
                                .await
                                else {
                                    debug!("Command Mode cancelled");
                                    utils::hide_recording_overlay(&ah);
                                    set_tray_state(&ah, TrayIconState::Idle);
                                    return;
                                };
                                match answer {
                                    Ok(answer) => (answer, false, false),
                                    Err(message) => {
                                        crate::overlay::show_bar_error(&ah, message);
                                        set_tray_state(&ah, TrayIconState::Idle);
                                        emit_transcription_complete(
                                            &ah,
                                            TranscriptionOutcome::Failed,
                                            sample_count,
                                            stop_time,
                                        );
                                        return;
                                    }
                                }
                            } else {
                                // Voice : snippets, dictionnaire, puis le nettoyage
                                // par le LLM local (texte brut après 3 s ou en cas d'erreur).
                                let Some(dictation) = complete_unless_cancelled(
                                    crate::voice::pipeline::finish_dictation(
                                        &ah,
                                        &transcription,
                                        app_exe.as_deref(),
                                        press_enter_enabled,
                                        show_formatting,
                                    ),
                                    || rm.was_cancelled_since(cancel_generation),
                                )
                                .await
                                else {
                                    debug!(
                                        "Transcription operation cancelled during output handling"
                                    );
                                    utils::hide_recording_overlay(&ah);
                                    set_tray_state(&ah, TrayIconState::Idle);
                                    return;
                                };

                                if rm.was_cancelled_since(cancel_generation) {
                                    debug!("Transcription operation cancelled before paste");
                                    utils::hide_recording_overlay(&ah);
                                    set_tray_state(&ah, TrayIconState::Idle);
                                    return;
                                }

                                // Voice : entrée texte seul (pas de fichier d'enregistrement),
                                // texte brut et final, app et durée de parole.
                                let post_processed = (dictation.final_text != transcription)
                                    .then(|| dictation.final_text.clone());
                                match hm.save_entry(
                                    String::new(),
                                    transcription,
                                    dictation.cleanup_requested,
                                    post_processed,
                                    None,
                                    language,
                                ) {
                                    Ok(entry) => {
                                        if let Err(err) = hm.record_dictation_details(
                                            entry.id,
                                            app_exe.as_deref(),
                                            speech_ms(sample_count),
                                        ) {
                                            warn!("Failed to record dictation details: {}", err);
                                        }
                                    }
                                    Err(err) => error!("Failed to save history entry: {}", err),
                                }
                                (
                                    dictation.final_text,
                                    dictation.cleanup_failed,
                                    dictation.press_enter,
                                )
                            };

                            // Le hook de l'utilisateur ne change que ce qui est collé ;
                            // l'historique ci-dessus garde le texte tel qu'il a été produit.
                            let Some(final_text) = complete_unless_cancelled(
                                crate::transcription_hook::apply(&ah, final_text),
                                || rm.was_cancelled_since(cancel_generation),
                            )
                            .await
                            else {
                                debug!("Transcription operation cancelled during hook");
                                utils::hide_recording_overlay(&ah);
                                set_tray_state(&ah, TrayIconState::Idle);
                                return;
                            };

                            if final_text.is_empty() && !press_enter {
                                finish_without_text(&ah, input_silent, sample_count, stop_time);
                            } else {
                                crate::timing::text_ready();
                                let ah_clone = ah.clone();
                                let paste_time = Instant::now();
                                let post_process_failed = cleanup_failed;
                                let rm_for_paste = Arc::clone(&rm);
                                // Pris avant que le thread de collage existe, donc
                                // avant que la session suivante puisse démarrer.
                                let session = RECORDING_SESSION.load(Ordering::SeqCst);
                                // Voice : le texte d'une dictée est surveillé pour
                                // détecter les corrections après le collage (pas une
                                // réponse du mode Commande, écrite par le LLM).
                                let learn_from = (!is_command && !final_text.is_empty())
                                    .then(|| final_text.clone());
                                // Hors du thread principal : le collage dort entre les étapes, et un
                                // collage dans les propres fenêtres de Voice a besoin du thread principal libre.
                                std::thread::Builder::new()
                                    .name("paste".into())
                                    .spawn(move || {
                                        if rm_for_paste.was_cancelled_since(cancel_generation) {
                                            debug!(
                                                "Transcription operation cancelled before paste"
                                            );
                                            utils::hide_recording_overlay(&ah_clone);
                                            set_tray_state(&ah_clone, TrayIconState::Idle);
                                            return;
                                        }

                                        // Une nouvelle session a pu prendre la main sur
                                        // l'interface pendant ce collage.
                                        let owns_ui =
                                            || RECORDING_SESSION.load(Ordering::SeqCst) == session;
                                        // Voice : « appuie sur Entrée » seul ne colle rien.
                                        let pasted = if final_text.is_empty() {
                                            Ok(utils::PasteOutcome::Pasted)
                                        } else {
                                            utils::paste(final_text, ah_clone.clone())
                                        };
                                        if press_enter
                                            && matches!(pasted, Ok(utils::PasteOutcome::Pasted))
                                        {
                                            // Laisse d'abord la cible recevoir le collage.
                                            std::thread::sleep(Duration::from_millis(100));
                                            if let Err(e) =
                                                crate::voice::selection::press_enter(&ah_clone)
                                            {
                                                warn!("Failed to press Enter: {}", e);
                                            }
                                        }
                                        let (outcome, notice) = match pasted {
                                            Ok(utils::PasteOutcome::Pasted) => {
                                                crate::timing::pasted();
                                                debug!(
                                                    "Text pasted successfully in {:?}",
                                                    paste_time.elapsed()
                                                );
                                                if let Some(text) = &learn_from {
                                                    crate::voice::learning::watch_after_paste(
                                                        &ah_clone, text,
                                                    );
                                                }
                                                // Ne touche pas à la notification d'une session plus récente.
                                                if owns_ui() {
                                                    notices::clear(
                                                        &ah_clone,
                                                        NoticeSource::Dictation,
                                                    );
                                                }
                                                let notice = post_process_failed.then(|| {
                                                    Notice::new(
                                                        NoticeCode::PostProcessFailed,
                                                        NoticeSource::Dictation,
                                                    )
                                                });
                                                (TranscriptionOutcome::Typed, notice)
                                            }
                                            Ok(utils::PasteOutcome::Blocked) => (
                                                TranscriptionOutcome::Failed,
                                                Some(Notice::new(
                                                    NoticeCode::PasteBlockedElevated,
                                                    NoticeSource::Dictation,
                                                )),
                                            ),
                                            Err(e) => {
                                                error!("Failed to paste transcription: {}", e);
                                                (
                                                    TranscriptionOutcome::Failed,
                                                    Some(Notice::new(
                                                        NoticeCode::PasteFailed,
                                                        NoticeSource::Dictation,
                                                    )),
                                                )
                                            }
                                        };
                                        match (owns_ui(), notice) {
                                            (true, Some(notice)) => {
                                                notices::raise(&ah_clone, notice)
                                            }
                                            (true, None) => {
                                                utils::hide_recording_overlay(&ah_clone)
                                            }
                                            (false, Some(notice)) => {
                                                notices::raise_without_overlay(&ah_clone, notice)
                                            }
                                            (false, None) => {}
                                        }
                                        if owns_ui() {
                                            set_tray_state(&ah_clone, TrayIconState::Idle);
                                        }
                                        emit_transcription_complete(
                                            &ah_clone,
                                            outcome,
                                            sample_count,
                                            stop_time,
                                        );
                                    })
                                    .map(|_| ())
                                    .unwrap_or_else(|e| {
                                        error!("Failed to start the paste thread: {:?}", e);
                                        utils::hide_recording_overlay(&ah);
                                        set_tray_state(&ah, TrayIconState::Idle);
                                        emit_transcription_complete(
                                            &ah,
                                            TranscriptionOutcome::Failed,
                                            sample_count,
                                            stop_time,
                                        );
                                    });
                            }
                        }
                        Err(err) => {
                            if rm.was_cancelled_since(cancel_generation) {
                                debug!(
                                    "Transcription operation cancelled after transcription error"
                                );
                                utils::hide_recording_overlay(&ah);
                                set_tray_state(&ah, TrayIconState::Idle);
                                return;
                            }

                            error!("Transcription failed: {}", err);
                            notices::raise(
                                &ah,
                                Notice::new(
                                    NoticeCode::TranscriptionFailed,
                                    NoticeSource::Dictation,
                                )
                                .with_detail(err.to_string()),
                            );
                            // Voice : aucune entrée pour une dictée échouée ; sans
                            // audio conservé, il n'y a rien à retranscrire.
                            set_tray_state(&ah, TrayIconState::Idle);
                            emit_transcription_complete(
                                &ah,
                                TranscriptionOutcome::Failed,
                                sample_count,
                                stop_time,
                            );
                        }
                    }
                }
            } else {
                debug!("No samples retrieved from recording stop");
                // Démonte tout worker de streaming pour que son canal ne fuie pas.
                tm.cancel_stream();
                utils::hide_recording_overlay(&ah);
                set_tray_state(&ah, TrayIconState::Idle);
                if !rm.was_cancelled_since(cancel_generation) {
                    emit_transcription_complete(&ah, TranscriptionOutcome::Empty, 0, stop_time);
                }
            }
        });

        debug!(
            "TranscribeAction::stop completed in {:?}",
            stop_time.elapsed()
        );
    }
}

// Action d'annulation
struct CancelAction;

impl ShortcutAction for CancelAction {
    fn start(&self, app: &AppHandle, _binding_id: &str, _shortcut_str: &str) {
        utils::cancel_current_operation(app);
    }

    fn stop(&self, _app: &AppHandle, _binding_id: &str, _shortcut_str: &str) {
        // Rien à faire à l'arrêt pour l'annulation
    }
}

// Action de test
struct TestAction;

impl ShortcutAction for TestAction {
    fn start(&self, app: &AppHandle, binding_id: &str, shortcut_str: &str) {
        log::info!(
            "Shortcut ID '{}': Started - {} (App: {})", // « Pressed » remplacé par « Started » par cohérence
            binding_id,
            shortcut_str,
            app.package_info().name
        );
    }

    fn stop(&self, app: &AppHandle, binding_id: &str, shortcut_str: &str) {
        log::info!(
            "Shortcut ID '{}': Stopped - {} (App: {})", // « Released » remplacé par « Stopped » par cohérence
            binding_id,
            shortcut_str,
            app.package_info().name
        );
    }
}

// Table statique des actions
pub static ACTION_MAP: Lazy<HashMap<String, Arc<dyn ShortcutAction>>> = Lazy::new(|| {
    let mut map = HashMap::new();
    map.insert(
        "transcribe".to_string(),
        Arc::new(TranscribeAction) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "transcribe_with_post_process".to_string(),
        Arc::new(TranscribeAction) as Arc<dyn ShortcutAction>,
    );
    // Voice : Ctrl+Win+Shift. Le coordinateur le fusionne avec l'accord de dictée
    // et l'exécute via le raccourci de dictée.
    map.insert(
        crate::voice::hotkey::COMMAND_BINDING.to_string(),
        Arc::new(TranscribeAction) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "cancel".to_string(),
        Arc::new(CancelAction) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "test".to_string(),
        Arc::new(TestAction) as Arc<dyn ShortcutAction>,
    );
    map
});

#[cfg(test)]
mod tests {
    use super::{complete_unless_cancelled, should_use_streaming_overlay, speech_ms};
    use crate::settings::OverlayStyle;
    use std::future;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn speech_length_follows_the_sample_rate() {
        assert_eq!(speech_ms(0), 0);
        assert_eq!(speech_ms(16_000), 1000);
        assert_eq!(speech_ms(240_000), 15_000);
    }

    #[test]
    fn completed_operation_returns_its_output() {
        let result = tauri::async_runtime::block_on(complete_unless_cancelled(
            future::ready("done"),
            || false,
        ));

        assert_eq!(result, Some("done"));
    }

    #[test]
    fn pending_operation_stops_after_cancellation() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_for_thread = Arc::clone(&cancelled);
        let cancel_thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(10));
            cancelled_for_thread.store(true, Ordering::Release);
        });

        let result = tauri::async_runtime::block_on(complete_unless_cancelled(
            future::pending::<()>(),
            || cancelled.load(Ordering::Acquire),
        ));

        cancel_thread.join().unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn live_overlay_uses_streaming_states_only_for_streaming_models() {
        assert!(should_use_streaming_overlay(OverlayStyle::Live, true));
        assert!(!should_use_streaming_overlay(OverlayStyle::Live, false));
        assert!(!should_use_streaming_overlay(OverlayStyle::Minimal, true));
        assert!(!should_use_streaming_overlay(OverlayStyle::None, true));
    }
}
