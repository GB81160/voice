//! Commandes des réunions (jalon 5).
//! Les erreurs arrivent à l'interface sous forme de messages en français.
//!
//! Chaque commande est `async` pour que Tauri l'exécute hors du thread principal
//! (arrêter une réunion attend la fin de son thread de capture).
#![warn(clippy::pedantic)]
// Tauri passe leurs arguments aux commandes par valeur.
#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use tauri::{AppHandle, Manager};

use crate::voice::meeting::{format, MeetingDevices, MeetingError, MeetingManager, MeetingStatus};
use crate::voice::store::meetings::{self, MeetingDetail, MeetingInfo};

const UNAVAILABLE: &str =
    "Les réunions ne sont pas disponibles : la base Voice n'a pas pu s'ouvrir.";

fn message(error: &MeetingError) -> String {
    tracing::warn!(target: "voice::meeting", erreur = %error, "commande de réunion en échec");
    error.to_string()
}

fn manager(app: &AppHandle) -> Result<Arc<MeetingManager>, String> {
    app.try_state::<Arc<MeetingManager>>()
        .map(|state| Arc::clone(state.inner()))
        .ok_or_else(|| UNAVAILABLE.to_owned())
}

/// Exécute `f` avec la connexion à la base.
fn with_conn<T>(
    app: &AppHandle,
    f: impl FnOnce(&rusqlite::Connection) -> Result<T, crate::voice::store::StoreError>,
) -> Result<T, String> {
    let manager = manager(app)?;
    let conn = manager
        .store()
        .conn()
        .map_err(|e| message(&MeetingError::Store(e)))?;
    f(&conn).map_err(|e| message(&MeetingError::Store(e)))
}

/// Les micros et les sorties dont le son peut être enregistré.
#[tauri::command]
#[specta::specta]
pub async fn meeting_devices() -> Result<MeetingDevices, String> {
    MeetingManager::devices().map_err(|e| message(&e))
}

/// Démarre une réunion. `input`/`output` : identifiants de périphérique, `None`
/// pour ceux par défaut de Windows ; `title` : `None` pour « Réunion du … ».
#[tauri::command]
#[specta::specta]
pub async fn meeting_start(
    app: AppHandle,
    input: Option<String>,
    output: Option<String>,
    title: Option<String>,
) -> Result<MeetingInfo, String> {
    let manager = manager(&app)?;
    tauri::async_runtime::spawn_blocking(move || manager.start(input, output, title))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| message(&e))
}

/// Arrête la réunion ; le résumé tourne ensuite en arrière-plan quand le LLM
/// est disponible.
#[tauri::command]
#[specta::specta]
pub async fn meeting_stop(app: AppHandle) -> Result<MeetingInfo, String> {
    let manager = manager(&app)?;
    tauri::async_runtime::spawn_blocking(move || manager.stop())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn meeting_status(app: AppHandle) -> Result<MeetingStatus, String> {
    Ok(manager(&app)?.status())
}

/// Toutes les réunions, la plus récente en premier.
#[tauri::command]
#[specta::specta]
pub async fn meeting_list(app: AppHandle) -> Result<Vec<MeetingInfo>, String> {
    with_conn(&app, meetings::list)
}

#[tauri::command]
#[specta::specta]
pub async fn meeting_get(app: AppHandle, id: i64) -> Result<MeetingDetail, String> {
    with_conn(&app, |conn| meetings::detail(conn, id))
}

#[tauri::command]
#[specta::specta]
pub async fn meeting_rename(app: AppHandle, id: i64, title: String) -> Result<(), String> {
    with_conn(&app, |conn| meetings::rename(conn, id, &title))?;
    let _ = tauri::Emitter::emit(&app, crate::voice::meeting::UPDATED_EVENT, ());
    Ok(())
}

/// Résume de nouveau la réunion ; renvoie le résumé, qui est aussi enregistré.
#[tauri::command]
#[specta::specta]
pub async fn meeting_summarize(app: AppHandle, id: i64) -> Result<String, String> {
    let manager = manager(&app)?;
    crate::voice::meeting::summarize(&app, manager.store(), id)
        .await
        .map_err(|e| message(&e))
}

/// Supprime la réunion : fichier FLAC, segments, résumé et ligne.
#[tauri::command]
#[specta::specta]
pub async fn meeting_delete(app: AppHandle, id: i64) -> Result<(), String> {
    manager(&app)?.delete(id).map_err(|e| message(&e))
}

/// Supprime seulement le fichier FLAC ; la transcription reste.
#[tauri::command]
#[specta::specta]
pub async fn meeting_delete_audio(app: AppHandle, id: i64) -> Result<(), String> {
    manager(&app)?.delete_audio(id).map_err(|e| message(&e))
}

/// Écrit la réunion en Markdown dans `path` (choisi dans une boîte d'enregistrement).
#[tauri::command]
#[specta::specta]
pub async fn meeting_export_markdown(app: AppHandle, id: i64, path: String) -> Result<(), String> {
    let detail = with_conn(&app, |conn| meetings::detail(conn, id))?;
    let started = format::local_time(detail.meeting.started_at);
    let content = format::markdown(&detail, &started);
    std::fs::write(&path, content).map_err(|e| message(&MeetingError::Io(e)))
}
