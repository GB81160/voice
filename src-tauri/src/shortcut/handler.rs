//! Logique partagée de traitement des événements de raccourci
//!
//! Ce module contient la logique commune de traitement des événements de raccourci,
//! utilisée par les implémentations Tauri et voice-keys.

use log::warn;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

use crate::actions::ACTION_MAP;
use crate::managers::audio::AudioRecordingManager;
use crate::settings::get_settings;
use crate::transcription_coordinator::is_transcribe_binding;
use crate::TranscriptionCoordinator;

/// Traite un événement de raccourci venant de l'une ou l'autre implémentation.
///
/// Cette fonction contient la logique partagée pour :
/// - chercher l'action dans ACTION_MAP
/// - gérer le raccourci d'annulation (ne se déclenche que pendant l'enregistrement)
/// - acheminer les raccourcis de transcription vers le coordinateur, qui applique le
///   mode d'activation configuré (bascule / appui-pour-parler / maintien ou bascule)
///
/// # Arguments
/// * `app` - Le handle de l'app Tauri
/// * `binding_id` - L'identifiant du raccourci (par exemple "transcribe", "cancel")
/// * `hotkey_string` - La représentation textuelle du raccourci
/// * `is_pressed` - S'il s'agit d'un appui (true) ou d'un relâchement (false)
pub fn handle_shortcut_event(
    app: &AppHandle,
    binding_id: &str,
    hotkey_string: &str,
    is_pressed: bool,
) {
    let settings = get_settings(app);

    // Les raccourcis de transcription sont traités par le coordinateur.
    if is_transcribe_binding(binding_id) {
        if let Some(coordinator) = app.try_state::<TranscriptionCoordinator>() {
            coordinator.send_input(
                binding_id,
                hotkey_string,
                is_pressed,
                settings.shortcut_activation,
                std::time::Duration::from_millis(settings.hold_threshold_ms),
            );
        } else {
            warn!("TranscriptionCoordinator is not initialized");
        }
        return;
    }

    let Some(action) = ACTION_MAP.get(binding_id) else {
        warn!(
            "No action defined in ACTION_MAP for shortcut ID '{}'. Shortcut: '{}', Pressed: {}",
            binding_id, hotkey_string, is_pressed
        );
        return;
    };

    // Raccourci d'annulation : ne se déclenche que pendant l'enregistrement et à l'appui
    if binding_id == "cancel" {
        let audio_manager = app.state::<Arc<AudioRecordingManager>>();
        if audio_manager.is_recording() && is_pressed {
            action.start(app, binding_id, hotkey_string);
        }
        return;
    }

    // Les autres raccourcis (par exemple "test") font un simple démarrage/arrêt à l'appui/au relâchement.
    if is_pressed {
        action.start(app, binding_id, hotkey_string);
    } else {
        action.stop(app, binding_id, hotkey_string);
    }
}
