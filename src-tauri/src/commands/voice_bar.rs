//! Commandes de Voice pour la barre flottante et les boutons de dictée de
//! l'interface : démarrer, arrêter et annuler une dictée, tester le micro, le
//! menu clic droit de la barre et le clic traversant, et « Masquer la barre au
//! partage d'écran ».
#![warn(clippy::pedantic)]
// Tauri passe leurs arguments aux commandes par valeur.
#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use tauri::{AppHandle, Manager};

use crate::managers::audio::AudioRecordingManager;
use crate::settings::{get_settings, write_settings};
use crate::voice::bar_input::{self, DictationRequest, HitArea};
use crate::voice::hotkey::DICTATION_BINDING;

/// Nom de source que le coordinateur journalise pour ces appuis.
const SOURCE: &str = "interface";

fn request_dictation(app: &AppHandle, request: DictationRequest) {
    let recording = app
        .try_state::<Arc<AudioRecordingManager>>()
        .is_some_and(|audio| audio.is_recording());
    let phase = crate::overlay::current_bar_state().state;
    if bar_input::should_toggle(request, phase, recording) {
        crate::signal_handle::send_transcription_input(app, DICTATION_BINDING, SOURCE);
    } else {
        tracing::debug!(?request, ?phase, recording, "demande de dictée ignorée");
    }
}

/// Démarre une dictée (clic sur la barre au repos, « Essayer la dictée »). Ne
/// fait rien si une dictée est en cours.
#[tauri::command]
#[specta::specta]
pub fn dictation_start(app: AppHandle) {
    request_dictation(&app, DictationRequest::Start);
}

/// Arrête l'écoute et colle, comme un second Ctrl+Win. Ne fait rien hors
/// enregistrement.
#[tauri::command]
#[specta::specta]
pub fn dictation_stop(app: AppHandle) {
    request_dictation(&app, DictationRequest::Stop);
}

/// Annule la dictée sans coller (la croix de la barre).
#[tauri::command]
#[specta::specta]
pub fn dictation_cancel(app: AppHandle) {
    crate::utils::cancel_current_operation(&app);
}

/// Ouvre `device` (un nom de la liste des micros, `null` pour celui par
/// défaut) et diffuse son niveau en `mic-level` vers la fenêtre principale jusqu'à
/// [`mic_test_stop`], pendant deux minutes au plus. Rien n'est enregistré.
#[tauri::command]
#[specta::specta]
pub async fn mic_test_start(app: AppHandle, device: Option<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::voice::mic_test::start(&app, device.as_deref())
    })
    .await
    .map_err(|error| {
        tracing::warn!(%error, "test du micro interrompu");
        "Le test du micro s'est interrompu. Réessaie.".to_owned()
    })?
    .map_err(|error| {
        tracing::warn!(%error, "test du micro impossible");
        "Ton micro n'a pas pu s'ouvrir. Vérifie qu'il est branché et autorisé.".to_owned()
    })
}

/// Arrête le test du micro et ferme le micro.
#[tauri::command]
#[specta::specta]
pub async fn mic_test_stop(app: AppHandle) {
    let _ = tauri::async_runtime::spawn_blocking(move || crate::voice::mic_test::stop(&app)).await;
}

/// « Masquer la barre au partage d'écran », appliqué immédiatement.
#[tauri::command]
#[specta::specta]
pub fn change_bar_hidden_in_screen_share_setting(app: AppHandle, enabled: bool) {
    let mut settings = get_settings(&app);
    settings.bar_hidden_in_screen_share = enabled;
    write_settings(&app, settings);
    crate::overlay::apply_screen_share_protection(&app);
}

/// Le menu clic droit de la barre (« Masquer une heure », « Ouvrir Voice »).
#[tauri::command]
#[specta::specta]
pub fn overlay_show_context_menu(app: AppHandle) -> Result<(), String> {
    crate::overlay::show_bar_context_menu(&app).map_err(|error| {
        tracing::warn!(%error, "menu de la barre non affiché");
        "Le menu de la barre n'a pas pu s'ouvrir.".to_owned()
    })
}

/// Où se trouvent la pastille et une notification visible, en pixels CSS de la
/// page de la barre ; le reste de la fenêtre de la barre laisse passer les clics.
#[tauri::command]
#[specta::specta]
pub fn overlay_set_hit_areas(areas: Vec<HitArea>) {
    crate::overlay::set_bar_hit_areas(areas);
}
