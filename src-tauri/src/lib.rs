// Politique de lint de Voice : le crate suit `clippy::pedantic`, mais les
// modules et éléments hérités de l'amont (environ 23 000 lignes jamais
// conformes à pedantic) s'en dispensent avec `#[allow(clippy::pedantic)]`, pour
// rester proches de l'amont. Le code propre à Voice (`mod voice` et tout nouveau
// module) n'a pas cette dispense. Les lints clippy hors pedantic s'appliquent à
// tout le crate.
#![warn(clippy::pedantic)]
#[allow(clippy::pedantic)] // code hérité de l'amont
mod actions;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod audio_feedback;
#[allow(clippy::pedantic)] // code hérité de l'amont
pub mod audio_toolkit;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod autostart;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod catalog;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod chinese_script;
#[allow(clippy::pedantic)] // code hérité de l'amont
pub mod cli;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod clipboard;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod commands;
#[allow(clippy::pedantic)] // code hérité de l'amont
pub mod engine_supervisor;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod input;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod language_detection;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod languages;
// Voice : réécrit comme client du llama-server local.
mod llm_client;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod managers;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod notices;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod overlay;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod paste_tx;
#[allow(clippy::pedantic)] // code hérité de l'amont
pub mod portable;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod settings;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod shortcut;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod signal_handle;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod system_languages;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod transcription_coordinator;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod transcription_hook;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod tray;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod tray_i18n;
#[allow(clippy::pedantic)] // code hérité de l'amont
mod utils;
// Ajouts propres à Voice : conformes à pedantic, sans dérogation.
mod timing;
mod voice;
pub mod webview_runtime;

pub use cli::CliArgs;
#[cfg(debug_assertions)]
use specta_typescript::{BigIntExportBehavior, Typescript};
use tauri_specta::{collect_commands, collect_events, Builder};
pub use utils::env_flag_enabled;

use env_filter::Builder as EnvFilterBuilder;
use managers::audio::AudioRecordingManager;
use managers::history::HistoryManager;
use managers::model::ModelManager;
use managers::transcription::TranscriptionManager;
use managers::transcription_jobs::TranscriptionJobManager;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use tauri::image::Image;
pub use transcription_coordinator::TranscriptionCoordinator;

use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Listener, Manager};
use tauri_plugin_log::{Builder as LogBuilder, RotationStrategy, Target, TargetKind};

use crate::settings::get_settings;

// Atomique global qui stocke le filtre de niveau du journal fichier
// On utilise un u8 pour stocker le log::LevelFilter sous forme de nombre
#[allow(clippy::pedantic)] // code hérité de l'amont
pub static FILE_LOG_LEVEL: AtomicU8 = AtomicU8::new(log::LevelFilter::Debug as u8);

/// Quand vaut `true`, les entrées du journal sont aussi transmises à la webview par
/// l'événement `log://log`, pour la visionneuse de journal en direct du panneau de
/// débogage. Réservé au mode débogage (la visionneuse en est le seul consommateur et
/// n'existe qu'en mode débogage), pour qu'une exécution normale ne diffuse jamais les
/// entrées du journal (qui peuvent contenir des chemins de fichiers ou du texte
/// transcrit) sur le bus d'événements du front. Synchronisé au démarrage et à chaque
/// bascule du mode débogage (voir `shortcut::change_debug_mode_setting`).
#[allow(clippy::pedantic)] // code hérité de l'amont
pub static WEBVIEW_LOG_STREAMING: AtomicBool = AtomicBool::new(false);

#[allow(clippy::pedantic)] // code hérité de l'amont
fn level_filter_from_u8(value: u8) -> log::LevelFilter {
    match value {
        0 => log::LevelFilter::Off,
        1 => log::LevelFilter::Error,
        2 => log::LevelFilter::Warn,
        3 => log::LevelFilter::Info,
        4 => log::LevelFilter::Debug,
        5 => log::LevelFilter::Trace,
        _ => log::LevelFilter::Trace,
    }
}

#[allow(clippy::pedantic)] // code hérité de l'amont
fn build_console_filter() -> env_filter::Filter {
    let mut builder = EnvFilterBuilder::new();

    match std::env::var("RUST_LOG") {
        Ok(spec) if !spec.trim().is_empty() => {
            if let Err(err) = builder.try_parse(&spec) {
                log::warn!(
                    "Ignoring invalid RUST_LOG value '{}': {}. Falling back to info-level console logging",
                    spec,
                    err
                );
                builder.filter_level(log::LevelFilter::Info);
            }
        }
        _ => {
            builder.filter_level(log::LevelFilter::Info);
        }
    }

    builder.build()
}

#[allow(clippy::pedantic)] // code hérité de l'amont
fn show_main_window(app: &AppHandle) {
    if let Some(main_window) = app.get_webview_window("main") {
        if let Err(e) = main_window.unminimize() {
            log::error!("Failed to unminimize webview window: {}", e);
        }
        if let Err(e) = main_window.show() {
            log::error!("Failed to show webview window: {}", e);
        }
        if let Err(e) = main_window.set_focus() {
            log::error!("Failed to focus webview window: {}", e);
        }
        return;
    }

    let webview_labels = app.webview_windows().keys().cloned().collect::<Vec<_>>();
    log::error!(
        "Main window not found. Webview labels: {:?}",
        webview_labels
    );
}

#[allow(clippy::pedantic)] // code hérité de l'amont
fn should_force_show_permissions_window(app: &AppHandle) -> bool {
    let model_manager = app.state::<Arc<ModelManager>>();
    let has_downloaded_models = model_manager
        .get_available_models()
        .iter()
        .any(|model| model.is_downloaded);

    if !has_downloaded_models {
        return false;
    }

    let status = commands::audio::get_windows_microphone_permission_status();
    if status.supported && status.overall_access == commands::audio::PermissionAccess::Denied {
        log::info!(
            "Windows microphone permissions are denied; forcing main window visible for onboarding"
        );
        return true;
    }

    false
}

#[allow(clippy::pedantic)] // code hérité de l'amont
fn initialize_core_logic(app_handle: &AppHandle) {
    // Enigo (simulation clavier et souris) n'est PAS initialisé ici : le front
    // appelle la commande `initialize_enigo` une fois l'accueil terminé.

    // Initialise les managers. L'enregistreur audio reçoit explicitement le routeur de
    // streaming, pour que le démarrage du micro toujours actif puisse brancher les trames
    // de l'aperçu en direct avant même que l'état Tauri soit rempli.
    let model_manager =
        Arc::new(ModelManager::new(app_handle).expect("Failed to initialize model manager"));
    let transcription_manager = Arc::new(
        TranscriptionManager::new(app_handle, model_manager.clone())
            .expect("Failed to initialize transcription manager"),
    );
    let recording_manager = Arc::new(
        AudioRecordingManager::new(app_handle, transcription_manager.stream_router())
            .expect("Failed to initialize recording manager"),
    );
    let history_manager =
        Arc::new(HistoryManager::new(app_handle).expect("Failed to initialize history manager"));

    // Ajoute les managers à l'état géré par Tauri
    app_handle.manage(recording_manager.clone());
    app_handle.manage(model_manager.clone());
    app_handle.manage(transcription_manager.clone());
    app_handle.manage(history_manager.clone());
    // Voice : purge de l'historique à 30 jours (maintenant, puis chaque jour) et magasin de données de Voice.
    history_manager.start_retention_task();
    if let Some(store) = voice::store::VoiceStore::open_for_app(app_handle) {
        app_handle.manage(store);
    }
    app_handle.manage(tray::TrayState::new());
    app_handle.manage(TranscriptionJobManager::new(app_handle));

    // Les raccourcis ne sont PAS initialisés ici : le front appelle la commande
    // `initialize_shortcuts` une fois l'accueil terminé, comme pour Enigo.

    // Récupère le thème actuel pour choisir l'icône initiale adaptée
    let initial_theme = tray::get_current_theme(app_handle);

    // Choisit l'icône initiale adaptée au thème
    let initial_icon_path = tray::get_icon_path(initial_theme, tray::TrayIconState::Idle, false);

    let mut tray_builder = TrayIconBuilder::with_id("voice")
        .icon(
            Image::from_path(
                app_handle
                    .path()
                    .resolve(initial_icon_path, tauri::path::BaseDirectory::Resource)
                    .unwrap(),
            )
            .unwrap(),
        )
        .tooltip(tray::tray_tooltip())
        .icon_as_template(true);

    // Convention de la zone de notification Windows : le clic gauche ouvre
    // l'application, le clic droit affiche le menu.
    tray_builder = tray_builder
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
            let opens_window = matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            );
            if opens_window {
                show_main_window(tray.app_handle());
            }
        });

    let tray = tray_builder
        .on_menu_event(|app, event| match event.id.as_ref() {
            // Voice : menu de la zone de notification (`voice::tray_menu`) et menu du clic
            // droit de la barre (`voice::bar_input`) ; ce gestionnaire reçoit tous les événements de menu.
            voice::tray_menu::SETTINGS => {
                show_main_window(app);
                let _ = app.emit_to("main", voice::tray_menu::NAVIGATE_EVENT, "settings");
            }
            voice::tray_menu::DICTATE => {
                commands::voice_bar::dictation_start(app.clone());
            }
            voice::tray_menu::NOTES => {
                show_main_window(app);
                let _ = app.emit_to("main", voice::tray_menu::NAVIGATE_EVENT, "notes");
            }
            voice::tray_menu::HIDE_BAR | voice::bar_input::MENU_HIDE_FOR_AN_HOUR => {
                overlay::hide_bar_for_an_hour(app);
            }
            voice::tray_menu::SHOW_BAR => {
                overlay::show_bar_again(app);
            }
            voice::bar_input::MENU_OPEN_VOICE => {
                show_main_window(app);
            }
            "notice" => {
                show_main_window(app);
            }
            "check_updates" => {
                let settings = settings::get_settings(app);
                if settings::update_checks_effectively_enabled(&settings) {
                    show_main_window(app);
                    let _ = app.emit("check-for-updates", ());
                }
            }
            "copy_last_transcript" => {
                tray::copy_last_transcript(app);
            }
            "unload_model" => {
                let transcription_manager = app.state::<Arc<TranscriptionManager>>();
                if !transcription_manager.is_model_loaded() {
                    log::warn!("No model is currently loaded.");
                    return;
                }
                if let Err(e) = transcription_manager.ensure_model_unlocked() {
                    log::warn!("{}", e);
                    return;
                }
                transcription_manager.request_unload();
                log::info!("Model unloaded via tray.");
            }
            "cancel" => {
                use crate::utils::cancel_current_operation;

                // Utilise l'annulation centralisée, qui gère toutes les opérations
                cancel_current_operation(app);
            }
            "quit" => {
                app.exit(0);
            }
            id if id.starts_with("model_select:") => {
                let model_id = id
                    .strip_prefix("model_select:")
                    .unwrap_or_default()
                    .to_string();
                let current_model = settings::get_settings(app).selected_model;
                if model_id == current_model {
                    return;
                }
                let app_clone = app.clone();
                std::thread::spawn(move || {
                    match commands::models::switch_active_model(&app_clone, &model_id) {
                        Ok(()) => {
                            log::info!("Model switched to {} via tray.", model_id);
                        }
                        Err(e) => {
                            log::error!("Failed to switch model via tray: {}", e);
                        }
                    }
                    tray::update_tray_menu(&app_clone);
                });
            }
            id if id.starts_with("language_select:") => {
                let language = id
                    .strip_prefix("language_select:")
                    .unwrap_or_default()
                    .to_string();
                if let Err(e) =
                    shortcut::change_selected_language_setting(app.clone(), language.clone())
                {
                    log::error!("Failed to switch language via tray: {}", e);
                    return;
                }
                log::info!("Language switched to {} via tray.", language);
                tray::rebuild_tray_menu(app);
            }
            _ => {}
        })
        .build(app_handle)
        .unwrap();
    app_handle.manage(tray);

    // Initialise le menu de la zone de notification à l'état inactif
    tray::update_tray_menu(app_handle);

    // Applique le réglage show_tray_icon
    let settings = settings::get_settings(app_handle);
    if !settings.show_tray_icon {
        tray::set_tray_visibility(app_handle, false);
    }

    // Rafraîchit le menu de la zone de notification quand l'état du modèle change
    let app_handle_for_listener = app_handle.clone();
    app_handle.listen("model-state-changed", move |_| {
        tray::update_tray_menu(&app_handle_for_listener);
    });
    // Un téléchargement ou une suppression peut changer ce que propose le sous-menu des
    // langues (l'arrivée du détecteur de langue rend Auto utilisable).
    for event in ["model-download-complete", "model-deleted"] {
        let app_handle_for_listener = app_handle.clone();
        app_handle.listen(event, move |_| {
            tray::update_tray_menu(&app_handle_for_listener);
        });
    }

    // Applique la préférence de démarrage automatique (tauri-plugin-autostart).
    autostart::apply_autostart(app_handle, settings.autostart_enabled);

    // Crée la fenêtre de la barre d'enregistrement (masquée par défaut)
    utils::create_recording_overlay(app_handle);
    // Voice : la barre au repos, quand elle reste visible entre les dictées, laisse
    // passer les clics dans sa partie transparente, et le test du micro.
    overlay::init_idle_bar(app_handle);
    overlay::start_click_through(app_handle);
    voice::mic_test::init(app_handle);
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::pedantic)] // code hérité de l'amont
fn trigger_update_check(app: AppHandle) -> Result<(), String> {
    let settings = settings::get_settings(&app);
    if !settings::update_checks_effectively_enabled(&settings) {
        return Ok(());
    }
    app.emit("check-for-updates", ())
        .map_err(|e| format!("Impossible de lancer la recherche de mise à jour : {e}"))?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::pedantic)] // code hérité de l'amont
fn show_main_window_command(app: AppHandle) -> Result<(), String> {
    show_main_window(&app);
    Ok(())
}

/// Convertit une panique inattendue du worker sans interface en échec normal de la
/// CLI. Sans cette garde, la boucle d'événements Tauri reste en vie après la fin du
/// worker, et `--transcribe-file` reste bloqué indéfiniment.
#[allow(clippy::pedantic)] // code hérité de l'amont
fn run_headless_guarded<F>(operation: F) -> i32
where
    F: FnOnce() -> i32,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)) {
        Ok(code) => code,
        Err(payload) => {
            let message = if let Some(message) = payload.downcast_ref::<&str>() {
                (*message).to_string()
            } else if let Some(message) = payload.downcast_ref::<String>() {
                message.clone()
            } else {
                "unknown panic".to_string()
            };
            eprintln!("error: headless transcription panicked: {message}");
            1
        }
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)] // Voice : disposition amont conservée.
mod headless_guard_tests {
    use super::run_headless_guarded;

    #[test]
    fn preserves_normal_exit_codes() {
        assert_eq!(run_headless_guarded(|| 2), 2);
    }

    #[test]
    fn converts_worker_panics_to_runtime_failures() {
        assert_eq!(run_headless_guarded(|| panic!("simulated failure")), 1);
    }
}

/// Transcription unique sans interface pour le chemin `--transcribe-file` /
/// `--list-devices`. Pilote le même `TranscriptionManager::transcribe` que l'app ;
/// pas de micro, pas de VAD, pas de téléchargement. Renvoie un code de sortie de
/// processus (0 succès, 1 échec à l'exécution, 2 entrée ou usage invalide).
#[allow(clippy::pedantic)] // code hérité de l'amont
fn run_headless_transcription(app: &AppHandle, args: &CliArgs) -> i32 {
    use std::time::Instant;

    // --list-devices : affiche les périphériques de calcul enregistrés (avec leurs indices) et quitte.
    // Utile sur les machines à plusieurs GPU pour trouver l'indice à passer à --device-index.
    if args.list_devices {
        let tm = app.state::<Arc<TranscriptionManager>>();
        let devices = match crate::managers::transcription::describe_compute_devices(&tm) {
            Ok(devices) => devices,
            Err(e) => {
                eprintln!("error: {}", e);
                return 1;
            }
        };
        if devices.is_empty() {
            println!("No transcribe-cpp compute devices registered.");
        } else {
            println!("transcribe-cpp compute devices:");
            for d in &devices {
                println!("  {}", d);
            }
        }
        if args.transcribe_file.is_none() {
            return 0;
        }
    }

    // --list-models : affiche le registre des modèles (catalogue + disque + personnalisés)
    // avec leurs identifiants (ceux qu'accepte `--model`), puis quitte. `--json` émet
    // tout le tableau ModelInfo, pour les scripts.
    if args.list_models {
        let model_manager = app.state::<Arc<ModelManager>>();
        let models = model_manager.get_available_models();
        if args.json {
            match serde_json::to_string_pretty(&models) {
                Ok(s) => println!("{}", s),
                Err(e) => {
                    eprintln!("error: failed to serialize models: {}", e);
                    return 1;
                }
            }
        } else if models.is_empty() {
            println!("No models available.");
        } else {
            println!("Available models (✓ = installed):");
            let width = models.iter().map(|m| m.id.len()).max().unwrap_or(0);
            for m in &models {
                let mark = if m.is_downloaded { "✓" } else { " " };
                let rec = if m.is_recommended {
                    "  [recommended]"
                } else {
                    ""
                };
                println!(
                    "  {}  {:<width$}  {}{}",
                    mark,
                    m.id,
                    m.name,
                    rec,
                    width = width
                );
            }
        }
        if args.transcribe_file.is_none() {
            return 0;
        }
    }

    let Some(wav) = args.transcribe_file.clone() else {
        return 0;
    };

    // read_wav_samples lit des échantillons entiers 16 bits sans aucune validation ;
    // l'app n'enregistre que du PCM 16 bits mono 16 kHz, donc on refuse tout le reste
    // plutôt que de transcrire n'importe quoi, avec un mauvais minutage ou un mauvais décodage.
    match hound::WavReader::open(&wav) {
        Ok(reader) => {
            let spec = reader.spec();
            if spec.sample_rate != 16_000
                || spec.channels != 1
                || spec.bits_per_sample != 16
                || spec.sample_format != hound::SampleFormat::Int
            {
                eprintln!(
                    "error: expected 16 kHz mono 16-bit PCM WAV, got {} Hz / {} ch / {}-bit {:?}",
                    spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
                );
                return 2;
            }
        }
        Err(e) => {
            eprintln!("error: cannot open {}: {}", wav.display(), e);
            return 2;
        }
    }

    let samples = match crate::audio_toolkit::read_wav_samples(&wav) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to read {}: {}", wav.display(), e);
            return 2;
        }
    };
    let audio_secs = samples.len() as f64 / 16_000.0;

    let tm = app.state::<Arc<TranscriptionManager>>();

    let model_id = args
        .model
        .clone()
        .unwrap_or_else(|| get_settings(app).selected_model);
    if model_id.is_empty() {
        eprintln!("error: no model selected (pass --model or pick one in the app)");
        return 2;
    }

    // --device-index impose un périphérique de calcul par son indice dans le registre
    // de --list-devices (modèles transcribe-cpp / famille whisper uniquement ; non
    // enregistré). Sans lui, le réglage d'accélérateur enregistré s'applique.
    let device_index = args.device_index;
    let requested_device = match device_index {
        Some(idx) => format!("index {}", idx),
        None => "settings".to_string(),
    };

    // Chargement à froid (chronométré).
    let load_start = Instant::now();
    if let Err(e) = tm.load_model_with_device(&model_id, device_index) {
        eprintln!("error: load_model('{}') failed: {}", model_id, e);
        return 1;
    }
    let load_ms = load_start.elapsed().as_millis() as u64;
    let bound_backend = tm.current_backend();

    let runs = args.repeat.unwrap_or(1).max(1);
    let mut times_ms: Vec<u64> = Vec::new();
    let mut text = String::new();
    for i in 0..runs {
        // Si le délai de déchargement du modèle vaut « Immédiatement », transcribe()
        // décharge le moteur après chaque passage ; on recharge (sans chronométrer) pour
        // que les répétitions fonctionnent et que le chronométrage de l'inférence plus bas
        // reste propre.
        if !tm.is_model_loaded() {
            if let Err(e) = tm.load_model_with_device(&model_id, device_index) {
                eprintln!("error: reload before run {} failed: {}", i + 1, e);
                return 1;
            }
        }
        let t = Instant::now();
        match tm.transcribe(samples.clone()) {
            Ok(out) => text = out,
            Err(e) => {
                eprintln!("error: transcribe failed: {}", e);
                return 1;
            }
        }
        times_ms.push(t.elapsed().as_millis() as u64);
    }
    let best_ms = times_ms.iter().copied().min().unwrap_or(0);
    let rtf = if best_ms > 0 {
        audio_secs / (best_ms as f64 / 1000.0)
    } else {
        0.0
    };

    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "model": model_id,
                "requested_device": requested_device,
                "bound_backend": bound_backend,
                "audio_secs": audio_secs,
                "load_ms": load_ms,
                "transcribe_ms": times_ms,
                "best_ms": best_ms,
                "rtf": rtf,
                "text": text,
            })
        );
    } else {
        println!(
            "model={} device={} backend={} audio={:.2}s load={}ms best={}ms rtf={:.2}x",
            model_id,
            requested_device,
            bound_backend.as_deref().unwrap_or("?"),
            audio_secs,
            load_ms,
            best_ms,
            rtf,
        );
        println!("text: {}", text);
    }
    0
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
#[allow(clippy::pedantic)] // code hérité de l'amont
pub fn run(cli_args: CliArgs) {
    // Détecte le mode portable avant tout le reste
    portable::init();

    // Lit les directives de journalisation console dans RUST_LOG, avec repli sur le
    // niveau info quand la variable n'est pas définie
    let console_filter = build_console_filter();

    let specta_builder = Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            shortcut::change_binding,
            shortcut::reset_binding,
            shortcut::change_shortcut_activation_setting,
            shortcut::change_hold_threshold_ms_setting,
            shortcut::change_audio_feedback_setting,
            shortcut::change_audio_feedback_volume_setting,
            shortcut::change_sound_theme_setting,
            shortcut::change_theme_setting,
            shortcut::change_start_hidden_setting,
            shortcut::change_autostart_setting,
            shortcut::change_translate_to_english_setting,
            shortcut::change_selected_language_setting,
            shortcut::change_spoken_languages_setting,
            shortcut::change_overlay_position_setting,
            shortcut::change_overlay_style_setting,
            shortcut::change_debug_mode_setting,
            shortcut::change_word_correction_threshold_setting,
            shortcut::change_extra_recording_buffer_setting,
            shortcut::change_language_detection_setting,
            shortcut::change_language_detection_window_setting,
            shortcut::change_paste_delay_ms_setting,
            shortcut::change_paste_delay_after_ms_setting,
            shortcut::change_reliable_paste_setting,
            shortcut::change_paste_method_setting,
            shortcut::change_external_script_path_setting,
            shortcut::change_clipboard_handling_setting,
            shortcut::change_auto_submit_setting,
            shortcut::change_auto_submit_key_setting,
            shortcut::change_post_process_enabled_setting,
            shortcut::change_experimental_enabled_setting,
            shortcut::update_custom_words,
            shortcut::suspend_all_bindings,
            shortcut::resume_all_bindings,
            shortcut::change_mute_while_recording_setting,
            shortcut::change_append_trailing_space_setting,
            shortcut::change_lazy_stream_close_setting,
            shortcut::change_vad_enabled_setting,
            shortcut::change_long_form_chunking_setting,
            shortcut::change_vad_backend_setting,
            shortcut::change_filler_word_removal_enabled_setting,
            shortcut::change_chinese_script_setting,
            shortcut::change_app_language_setting,
            shortcut::change_update_checks_setting,
            shortcut::change_show_whats_new_on_update_setting,
            shortcut::change_whats_new_last_seen_version_setting,
            shortcut::change_keyboard_implementation_setting,
            shortcut::get_keyboard_implementation,
            shortcut::change_show_tray_icon_setting,
            shortcut::change_transcribe_accelerator_setting,
            shortcut::change_transcribe_gpu_device,
            shortcut::get_available_accelerators,
            shortcut::keyboard_hook::start_shortcut_recording,
            shortcut::keyboard_hook::stop_shortcut_recording,
            trigger_update_check,
            show_main_window_command,
            commands::cancel_operation,
            commands::is_portable,
            commands::is_update_checks_locked,
            commands::get_app_dir_path,
            commands::get_app_settings,
            commands::get_default_settings,
            commands::get_log_dir_path,
            commands::set_log_level,
            commands::open_recordings_folder,
            commands::open_log_dir,
            commands::open_app_data_dir,
            commands::initialize_enigo,
            commands::initialize_shortcuts,
            commands::complete_onboarding,
            commands::models::get_available_models,
            commands::models::get_model_info,
            commands::models::download_model,
            commands::models::download_language_detector,
            commands::models::is_language_detector_downloaded,
            commands::models::delete_model,
            commands::models::get_retired_models,
            commands::models::delete_retired_model,
            commands::models::cancel_download,
            commands::models::set_active_model,
            commands::models::get_current_model,
            commands::models::get_transcription_model_status,
            commands::models::is_model_loading,
            commands::models::rescan_local_models,
            commands::audio::update_microphone_mode,
            commands::audio::get_microphone_mode,
            commands::audio::get_windows_microphone_permission_status,
            commands::audio::open_microphone_privacy_settings,
            commands::audio::get_available_microphones,
            commands::audio::set_selected_microphone,
            commands::audio::get_selected_microphone,
            commands::audio::get_available_output_devices,
            commands::audio::set_selected_output_device,
            commands::audio::get_selected_output_device,
            commands::audio::play_test_sound,
            commands::audio::check_custom_sounds,
            commands::audio::is_recording,
            commands::audio::get_microphone_channels,
            commands::audio::set_selected_channel,
            commands::transcription::set_model_unload_timeout,
            commands::transcription::get_model_load_status,
            commands::transcription::get_language_status,
            commands::transcription::unload_model_manually,
            commands::history::get_history_entries,
            commands::history::toggle_history_entry_saved,
            commands::history::get_audio_file_path,
            commands::history::delete_history_entry,
            commands::history::retry_history_entry_transcription,
            commands::history::cancel_history_entry_transcription,
            commands::history::transcribe_file,
            commands::history::update_history_limit,
            commands::history::update_recording_retention_period,
            notices::get_active_notices,
            notices::dismiss_notice,
            notices::dismiss_overlay_notice,
            commands::voice_data::dictionary_list,
            commands::voice_data::dictionary_add,
            commands::voice_data::dictionary_update,
            commands::voice_data::dictionary_set_starred,
            commands::voice_data::dictionary_delete,
            commands::voice_data::dictionary_import_csv,
            commands::voice_data::dictionary_export_csv,
            commands::voice_data::dictionary_accept_suggestion,
            commands::voice_data::change_learn_from_corrections_setting,
            commands::voice_data::snippet_list,
            commands::voice_data::snippet_add,
            commands::voice_data::snippet_update,
            commands::voice_data::snippet_delete,
            commands::voice_data::snippet_import_csv,
            commands::voice_data::snippet_export_csv,
            commands::voice_data::style_get,
            commands::voice_data::style_set_family_tone,
            commands::voice_data::style_set_family_apps,
            commands::voice_data::style_set_cleanup_level,
            commands::voice_data::note_list,
            commands::voice_data::note_get,
            commands::voice_data::note_create,
            commands::voice_data::note_save,
            commands::voice_data::note_delete,
            commands::voice_data::history_list,
            commands::voice_data::history_delete,
            commands::voice_data::history_clear,
            commands::voice_data::history_raw,
            commands::voice_data::stats_get,
            commands::voice_data::erase_data,
            commands::voice_llm::llm_list_models,
            commands::voice_llm::llm_status,
            commands::voice_llm::change_llm_model_setting,
            commands::voice_llm::change_overlay_always_visible_setting,
            commands::voice_llm::change_command_mode_enabled_setting,
            commands::voice_llm::change_press_enter_command_setting,
            commands::voice_llm::overlay_get_state,
            commands::voice_llm::overlay_hide_for_an_hour,
            commands::voice_llm::overlay_show_again,
            commands::voice_llm::llm_download_model,
            commands::voice_llm::llm_cancel_download,
            commands::voice_bar::dictation_start,
            commands::voice_bar::dictation_stop,
            commands::voice_bar::dictation_cancel,
            commands::voice_bar::mic_test_start,
            commands::voice_bar::mic_test_stop,
            commands::voice_bar::change_bar_hidden_in_screen_share_setting,
            commands::voice_bar::overlay_show_context_menu,
            commands::voice_bar::overlay_set_hit_areas,
            commands::meetings::meeting_devices,
            commands::meetings::meeting_start,
            commands::meetings::meeting_stop,
            commands::meetings::meeting_status,
            commands::meetings::meeting_list,
            commands::meetings::meeting_get,
            commands::meetings::meeting_rename,
            commands::meetings::meeting_summarize,
            commands::meetings::meeting_delete,
            commands::meetings::meeting_delete_audio,
            commands::meetings::meeting_export_markdown,
        ])
        .events(collect_events![
            managers::history::HistoryUpdatePayload,
            managers::transcription_jobs::TranscriptionJob,
            managers::transcription::StreamTextEvent,
            managers::transcription::StreamPhaseEvent,
            transcription_coordinator::RecordingStateEvent,
            actions::TranscriptionCompleteEvent,
            notices::NoticesChanged,
            voice::store::stats::HistoryUpdated,
            voice::store::stats::StatsUpdated,
            voice::learning::DictionarySuggestion,
        ])
        // Voice (réunions) : contenus des événements émis par nom
        // (`meeting-segment`, `meeting-alert`, `meeting-summary`).
        .typ::<voice::meeting::MeetingSegmentEvent>()
        .typ::<voice::meeting::MeetingAlert>()
        .typ::<voice::meeting::MeetingSummaryEvent>();

    #[cfg(debug_assertions)] // <- Export uniquement hors builds release
    specta_builder
        .export(
            Typescript::default().bigint(BigIntExportBehavior::Number),
            "../src/bindings.ts",
        )
        .expect("Failed to export typescript bindings");

    let invoke_handler = specta_builder.invoke_handler();

    // Le chemin sans interface doit tourner dans sa propre instance (voir la note
    // single-instance plus bas), sans transmettre à une app déjà lancée.
    let headless_mode =
        cli_args.transcribe_file.is_some() || cli_args.list_devices || cli_args.list_models;

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            LogBuilder::new()
                .level(log::LevelFilter::Trace) // Niveau le plus verbeux, en global
                // Voice : le client HTTP interroge llama-server (santé, requêtes)
                // en continu ; ses traces de connexion noyaient le journal.
                .level_for("reqwest", log::LevelFilter::Warn)
                .level_for("hyper", log::LevelFilter::Warn)
                .level_for("hyper_util", log::LevelFilter::Warn)
                // Voice : enigo journalise en debug le texte qu'il tape (collage
                // direct) ; le texte dicté ne doit jamais finir dans le journal.
                .level_for("enigo", log::LevelFilter::Warn)
                .max_file_size(500_000)
                .rotation_strategy(RotationStrategy::KeepOne)
                .clear_targets()
                .targets([
                    // La sortie console respecte la variable d'environnement RUST_LOG. En mode
                    // sans interface (--transcribe-file/--list-devices/--list-models), stdout ne
                    // porte que le résultat (JSON ou texte brut) : les journaux console partent donc
                    // sur stderr, pour garder stdout propre à l'analyse en CI.
                    Target::new(if headless_mode {
                        TargetKind::Stderr
                    } else {
                        TargetKind::Stdout
                    })
                    .filter({
                        let console_filter = console_filter.clone();
                        move |metadata| console_filter.enabled(metadata)
                    }),
                    // Les journaux fichier respectent les réglages de l'utilisateur (stockés dans l'atomique FILE_LOG_LEVEL)
                    Target::new(if let Some(data_dir) = portable::data_dir() {
                        TargetKind::Folder {
                            path: data_dir.join("logs"),
                            file_name: Some("voice".into()),
                        }
                    } else {
                        TargetKind::LogDir {
                            file_name: Some("voice".into()),
                        }
                    })
                    .filter(|metadata| {
                        let file_level = FILE_LOG_LEVEL.load(Ordering::Relaxed);
                        metadata.level() <= level_filter_from_u8(file_level)
                    }),
                    // Diffuse les journaux vers la webview (par l'événement `log://log`) pour que la
                    // visionneuse de journal en direct du panneau de débogage les affiche en temps
                    // réel. Actif seulement en mode débogage (son seul consommateur), et partage le
                    // niveau du journal fichier pour que le réglage « Log Level » contrôle la verbosité.
                    Target::new(TargetKind::Webview).filter(|metadata| {
                        WEBVIEW_LOG_STREAMING.load(Ordering::Relaxed)
                            && metadata.level()
                                <= level_filter_from_u8(FILE_LOG_LEVEL.load(Ordering::Relaxed))
                    }),
                ])
                .build(),
        );

    // Single-instance transmet les arguments de la CLI à une instance déjà lancée, puis
    // quitte. Le chemin sans interface (--transcribe-file/--list-devices/--list-models)
    // deviendrait alors une opération muette dès que l'app est déjà ouverte : on le
    // saute donc en mode sans interface et on lance une instance autonome à la place.
    if !headless_mode {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            #[cfg(feature = "recette")]
            if crate::voice::recette::handle_args(&args) {
                return;
            }
            if args.iter().any(|a| a == "--toggle-transcription") {
                signal_handle::send_transcription_input(app, "transcribe", "CLI");
            } else if args.iter().any(|a| a == "--toggle-post-process") {
                signal_handle::send_transcription_input(app, "transcribe_with_post_process", "CLI");
            } else if args.iter().any(|a| a == "--cancel") {
                crate::utils::cancel_current_operation(app);
            } else {
                // Un second processus lancé sans option de commande à distance
                // (par exemple l'exécutable relancé) : affiche la fenêtre.
                show_main_window(app);
            }
        }));
    }

    let app = builder
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_process::init())
        // Voice : pas de plugin de mise à jour (aucun appel réseau à l'exécution).
        .plugin(tauri_plugin_os::init())
        .plugin(system_languages::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .manage(cli_args.clone())
        .manage(notices::NoticeStore::default())
        .setup(move |app| {
            if let Some(folder) = webview_runtime::fallback_folder() {
                log::warn!(
                    "WebView2 introuvable par son enregistrement, runtime désigné : {}",
                    folder.display()
                );
            }
            log::info!(
                "Vulkan layer policy: VK_LOADER_LAYERS_DISABLE={:?}, VOICE_KEEP_VULKAN_IMPLICIT_LAYERS={}",
                std::env::var_os("VK_LOADER_LAYERS_DISABLE"),
                utils::env_flag_enabled("VOICE_KEEP_VULKAN_IMPLICIT_LAYERS"),
            );
            system_languages::log_system_languages();

            specta_builder.mount_events(app);

            // Chemin unique sans interface (`--transcribe-file` / `--list-devices` /
            // `--list-models`) : n'initialise que ce dont la transcription a besoin (les
            // plugins store et paths, les managers de modèles et de transcription, le backend
            // transcribe-cpp et les réglages d'accélérateur), puis s'exécute sur un thread de
            // travail et quitte. Saute volontairement la fenêtre, la zone de notification, la
            // barre flottante, l'enregistreur audio (pour ne jamais ouvrir le micro, même avec
            // always_on_microphone), les gestionnaires de signaux et le démarrage automatique
            // que met en place initialize_core_logic.
            if headless_mode {
                let app_handle = app.handle().clone();
                let model_manager = Arc::new(
                    ModelManager::new(&app_handle).expect("Failed to initialize model manager"),
                );
                let transcription_manager = Arc::new(
                    TranscriptionManager::new(&app_handle, model_manager.clone())
                        .expect("Failed to initialize transcription manager"),
                );
                managers::transcription::report_compute_devices(&transcription_manager);
                app_handle.manage(model_manager);
                app_handle.manage(transcription_manager);

                let handle = app_handle.clone();
                let args = cli_args.clone();
                std::thread::spawn(move || {
                    let code = run_headless_guarded(|| run_headless_transcription(&handle, &args));
                    // Libère le moteur chargé avant de quitter, pour que son worker de transcription
                    // reçoive l'ordre de s'arrêter proprement.
                    if let Some(tm) = handle.try_state::<Arc<TranscriptionManager>>() {
                        let _ = tm.unload_model();
                    }
                    // process::exit (et non app.exit, qui quitte toujours avec 0) pour que le code de
                    // sortie remonte au shell, pour les contrôles en CI. On vide les tampons d'abord,
                    // car process::exit n'exécute ni destructeurs ni vidage de tampons.
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    let _ = std::io::stderr().flush();
                    std::process::exit(code);
                });
                return Ok(());
            }

            // Crée la fenêtre principale par programme pour pouvoir régler data_directory
            // en mode portable (redirige le cache WebView2 vers le dossier Data portable)
            let mut win_builder =
                tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("/".into()))
                    .title("Voice")
                    .inner_size(utils::MAIN_WINDOW_SIZE.0, utils::MAIN_WINDOW_SIZE.1)
                    .min_inner_size(utils::MAIN_WINDOW_MIN_SIZE.0, utils::MAIN_WINDOW_MIN_SIZE.1)
                    .resizable(true)
                    .maximizable(true)
                    .additional_browser_args(utils::WEBVIEW_BROWSER_ARGS)
                    .visible(false);

            if let Some(data_dir) = portable::data_dir() {
                win_builder = win_builder.data_directory(data_dir.join("webview"));
            }

            let main_window = win_builder.build()?;

            // Désactive les raccourcis du navigateur WebView2 (F5, F6, Ctrl+F, F12, ...).
            // Une fenêtre de réglages n'en a pas l'usage, et appuyer sur F6 pendant
            // l'enregistrement d'un raccourci rendait toute la fenêtre blanche, d'après un
            // signalement (ticket amont #1940), sans doute en déclenchant le cycle de focus de
            // WebView2. Les DevTools restent actifs ; seul le raccourci F12 est perdu.
            let _ = main_window.with_webview(|webview| unsafe {
                use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
                use windows::core::Interface;

                let result = webview
                    .controller()
                    .CoreWebView2()
                    .and_then(|core| core.Settings())
                    .and_then(|settings| settings.cast::<ICoreWebView2Settings3>())
                    .and_then(|settings| settings.SetAreBrowserAcceleratorKeysEnabled(false));

                if let Err(error) = result {
                    log::warn!("Failed to disable WebView2 browser accelerators: {error}");
                }
            });

            let mut settings = get_settings(app.handle());

            // Applique le thème enregistré à la barre de titre native avant
            // l'affichage de la fenêtre, pour éviter un flash du mauvais thème.
            shortcut::apply_window_theme(app.handle(), settings.theme);

            // L'option CLI --debug prime sur debug_mode et le niveau de journal (à l'exécution seulement, non enregistré)
            if cli_args.debug {
                settings.debug_mode = true;
                settings.log_level = settings::LogLevel::Trace;
            }

            let tauri_log_level: tauri_plugin_log::LogLevel = settings.log_level.into();
            let file_log_level: log::Level = tauri_log_level.into();
            // Stocke le niveau du journal fichier dans l'atomique utilisé par le filtre
            FILE_LOG_LEVEL.store(file_log_level.to_level_filter() as u8, Ordering::Relaxed);
            // Ne transmet les journaux à la webview qu'en mode débogage (la visionneuse de
            // journal en direct en est le seul consommateur et n'existe qu'en mode débogage).
            // Cela respecte aussi la dérogation `--debug` appliquée à `settings` plus haut.
            // Construit d'abord le runtime : ses journaux Trace rentreraient dans spawn() en
            // pleine initialisation et provoqueraient un interblocage.
            let _ = tauri::async_runtime::handle();
            WEBVIEW_LOG_STREAMING.store(settings.debug_mode, Ordering::Relaxed);
            let app_handle = app.handle().clone();
            app.manage(TranscriptionCoordinator::new(app_handle.clone()));

            initialize_core_logic(&app_handle);
            // Voice : LLM local (nettoyage, mode Commande) ; chargé au lancement quand
            // le nettoyage est actif.
            voice::llm::init(&app_handle);
            // Voice : réunions (jalon 5), sur le magasin de données de Voice.
            voice::meeting::init(&app_handle);
            // Voice : détecteur de voix et modèle de transcription chargés maintenant
            // plutôt qu'au premier Ctrl+Win (le micro reste fermé).
            voice::warmup::at_startup(&app_handle);

            // Remplit le cache « barre activée » depuis les réglages initiaux, pour que le
            // chemin audio (overlay::emit_levels, appelé environ 24 fois par seconde pendant
            // l'enregistrement) fasse une simple lecture atomique au lieu de lire le store Tauri.
            // Tenu à jour par shortcut::change_overlay_style_setting.
            overlay::update_overlay_enabled_cache(
                settings.overlay_style != settings::OverlayStyle::None,
            );

            // Préchauffe l'énumération des GPU et accélérateurs sur un thread d'arrière-plan,
            // pour la garder hors du chemin de démarrage. get_available_accelerators énumère
            // alors les fournisseurs d'exécution ORT et les périphériques de calcul de
            // transcribe-cpp ; sans cela, le coût est payé de façon synchrone quand
            // l'utilisateur ouvre pour la première fois les réglages avancés, ce qui fige
            // l'interface. La liste des périphériques est gardée par le moteur de transcription
            // et rafraîchie par chaque worker qu'il lance et qui peut utiliser le GPU (les
            // workers uniquement CPU ne le voient pas).
            let devices_app_handle = app_handle.clone();
            std::thread::spawn(move || {
                let tm = devices_app_handle.state::<Arc<TranscriptionManager>>();
                crate::managers::transcription::report_compute_devices(&tm);
                let _ = crate::managers::transcription::get_available_accelerators(&tm);
            });

            // Masque l'icône de la zone de notification si --no-tray a été passé
            if cli_args.no_tray {
                tray::set_tray_visibility(&app_handle, false);
            }

            // N'affiche la fenêtre principale que si l'app ne démarre pas masquée.
            // L'option CLI --start-hidden prime sur le réglage.
            // Mais si le premier lancement des permissions est requis, la fenêtre s'affiche toujours.
            let should_hide = settings.start_hidden || cli_args.start_hidden;
            let should_force_show = should_force_show_permissions_window(&app_handle);

            // Sans icône de zone de notification, la fenêtre reste le seul
            // accès à l'application : on l'affiche même en démarrage masqué.
            let tray_available = settings.show_tray_icon && !cli_args.no_tray;
            if should_force_show || !should_hide || !tray_available {
                show_main_window(&app_handle);
            }

            // Aucune instance ne tournait : aucun rappel single-instance ne traite
            // cette option, on le fait ici (ticket amont #2554).
            // Doit rester à la fin de setup() : l'enregistrement démarre immédiatement et a
            // besoin des managers, de la zone de notification et de la barre flottante.
            if cli_args.toggle_transcription {
                signal_handle::send_transcription_input(&app_handle, "transcribe", "CLI");
            } else if cli_args.toggle_post_process {
                signal_handle::send_transcription_input(
                    &app_handle,
                    "transcribe_with_post_process",
                    "CLI",
                );
            }

            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _res = window.hide();
            }
            tauri::WindowEvent::ThemeChanged(theme) => {
                log::info!("Theme changed to: {:?}", theme);
                // Réapplique l'état actuel de la zone de notification avec le jeu d'icônes du nouveau thème
                utils::refresh_tray_icon(window.app_handle());
            }
            _ => {}
        })
        .invoke_handler(invoke_handler)
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    // Aucun démontage de la transcription à la sortie : transcribe.cpp ne tourne que
    // dans le processus worker, qui se termine de lui-même dès que ce processus ferme
    // son côté du stdin du worker, même s'il est bloqué. Attendre un déchargement ici
    // pourrait bloquer la fermeture derrière un chargement de modèle bloqué.
    app.run(|app, event| {
        // Voice : arrête llama-server (le job object le tue aussi si Voice
        // meurt sans cet événement).
        // Voice : une réunion en cours est d'abord arrêtée, pour que son fichier FLAC soit
        // complet.
        if let tauri::RunEvent::Exit = event {
            voice::meeting::shutdown(app);
            voice::llm::shutdown(app);
        }
    });
}
