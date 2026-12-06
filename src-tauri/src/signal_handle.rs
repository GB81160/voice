use crate::TranscriptionCoordinator;
use log::warn;
use tauri::{AppHandle, Manager};

/// Envoie une entrée de transcription au coordinateur.
/// Utilisé par les options de la CLI et tout autre déclencheur externe.
pub fn send_transcription_input(app: &AppHandle, binding_id: &str, source: &str) {
    if let Some(c) = app.try_state::<TranscriptionCoordinator>() {
        c.send_external_input(binding_id, source);
    } else {
        warn!("TranscriptionCoordinator not initialized");
    }
}
