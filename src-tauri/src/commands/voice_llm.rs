//! Commandes de Voice pour le LLM local, le mode Commande et la barre flottante
//! (jalon 3). Le niveau de nettoyage se règle via `voice_data`
//! (`style_set_cleanup_level`), pas ici.
#![warn(clippy::pedantic)]
// Tauri passe leurs arguments aux commandes par valeur.
#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use serde::Serialize;
use specta::Type;
use tauri::{AppHandle, Emitter, State};

use crate::managers::model::ModelManager;
use crate::settings::{get_settings, write_settings};
use crate::voice::bar::OverlayState;
use crate::voice::hotkey::COMMAND_BINDING;
use crate::voice::llm::catalog::{self, LlmModel};
use crate::voice::llm::manager::LlmStatus;

/// Un LLM du catalogue et son état sur cette machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LlmModelInfo {
    pub id: String,
    pub name: String,
    /// Taille du téléchargement.
    pub size_bytes: u64,
    /// Le fichier est sur le disque et utilisable.
    pub downloaded: bool,
    /// Un téléchargement est en cours (la progression arrive en `model-download-progress`).
    pub downloading: bool,
    /// Octets conservés d'un téléchargement interrompu, repris par le suivant.
    pub partial_bytes: u64,
    /// Le modèle choisi pour le nettoyage et le mode Commande.
    pub selected: bool,
}

/// L'état de `model`, d'après ce qui est sur le disque et les réglages.
#[must_use]
pub fn model_info(
    model: &LlmModel,
    downloaded: bool,
    downloading: bool,
    partial_bytes: u64,
    selected_id: &str,
) -> LlmModelInfo {
    LlmModelInfo {
        id: model.id.to_owned(),
        name: model.name.to_owned(),
        size_bytes: model.size_bytes,
        downloaded,
        downloading: downloading && !downloaded,
        partial_bytes: if downloaded { 0 } else { partial_bytes },
        selected: model.id == selected_id,
    }
}

fn find_model(model_id: &str) -> Result<&'static LlmModel, String> {
    catalog::find(model_id).ok_or_else(|| format!("Modèle de mise en forme inconnu : {model_id}"))
}

/// Les modèles utilisables par le nettoyage et le mode Commande, celui par défaut en premier.
#[tauri::command]
#[specta::specta]
pub fn llm_list_models(
    app: AppHandle,
    model_manager: State<'_, Arc<ModelManager>>,
) -> Vec<LlmModelInfo> {
    let manager = crate::voice::llm::manager(&app);
    let selected = manager.as_ref().map_or_else(
        || get_settings(&app).llm_model,
        crate::voice::llm::LlmManager::model_id,
    );
    catalog::LLM_MODELS
        .iter()
        .map(|model| {
            let downloaded = manager
                .as_ref()
                .is_some_and(|manager| manager.model_path(model).is_some());
            model_info(
                model,
                downloaded,
                model_manager.is_llm_downloading(model),
                model_manager.llm_partial_bytes(model),
                &selected,
            )
        })
        .collect()
}

/// Télécharge `model_id` depuis Hugging Face (reprise, taille et SHA-256
/// vérifiés), avec les événements `model-download-*` des modèles de transcription.
/// Se résout à la fin du téléchargement ; un téléchargement annulé se résout sans erreur.
/// Le modèle choisi commence à se charger juste après son téléchargement.
#[tauri::command]
#[specta::specta]
pub async fn llm_download_model(
    app: AppHandle,
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<(), String> {
    let model = find_model(&model_id)?;
    match model_manager.download_llm_model(model).await {
        Ok(true) => {
            if let Some(manager) = crate::voice::llm::manager(&app) {
                if manager.model_id() == model.id && crate::voice::llm::cleanup_enabled(&app) {
                    manager.prewarm();
                }
            }
            Ok(())
        }
        Ok(false) => Ok(()),
        Err(error) => {
            tracing::warn!(model = model.id, %error, "téléchargement du LLM en échec");
            let message =
                "Le téléchargement a échoué. Vérifie ta connexion puis relance-le : il reprendra où il s'est arrêté."
                    .to_owned();
            let _ = app.emit(
                "model-download-failed",
                serde_json::json!({ "model_id": model.id, "error": &message }),
            );
            Err(message)
        }
    }
}

/// Arrête le téléchargement de `model_id` ; ce qui a été téléchargé est gardé pour
/// la tentative suivante.
#[tauri::command]
#[specta::specta]
pub fn llm_cancel_download(
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<(), String> {
    let model = find_model(&model_id)?;
    model_manager.cancel_download(model.id).map_err(|error| {
        tracing::warn!(model = model.id, %error, "annulation du téléchargement du LLM");
        "Le téléchargement n'a pas pu être annulé.".to_owned()
    })
}

/// Indique si le LLM est arrêté, en chargement, prêt ou en échec, et pourquoi.
#[tauri::command]
#[specta::specta]
pub fn llm_status(app: AppHandle) -> Option<LlmStatus> {
    crate::voice::llm::manager(&app).map(|manager| manager.status())
}

/// Choisit le LLM ; le serveur en cours est remplacé à la prochaine utilisation.
#[tauri::command]
#[specta::specta]
pub fn change_llm_model_setting(app: AppHandle, model_id: String) -> Result<(), String> {
    find_model(&model_id)?;
    let mut settings = get_settings(&app);
    settings.llm_model.clone_from(&model_id);
    write_settings(&app, settings);
    if let Some(manager) = crate::voice::llm::manager(&app) {
        manager.set_model(&model_id);
    }
    Ok(())
}

/// « Barre toujours visible » entre les dictées.
#[tauri::command]
#[specta::specta]
pub fn change_overlay_always_visible_setting(app: AppHandle, enabled: bool) {
    let mut settings = get_settings(&app);
    settings.overlay_always_visible = enabled;
    write_settings(&app, settings);
    crate::overlay::apply_bar_visibility(&app);
}

/// Active ou désactive le mode Commande (Ctrl+Win+Shift).
#[tauri::command]
#[specta::specta]
pub fn change_command_mode_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = get_settings(&app);
    settings.command_mode_enabled = enabled;
    let binding = settings.bindings.get(COMMAND_BINDING).cloned();
    write_settings(&app, settings);
    let Some(binding) = binding else {
        return Ok(());
    };
    let result = if enabled {
        crate::shortcut::register_shortcut(&app, binding)
    } else {
        crate::shortcut::unregister_shortcut(&app, binding)
    };
    result.map_err(|error| {
        tracing::warn!(%error, enabled, "raccourci du mode commande non mis à jour");
        "Le raccourci du mode commande n'a pas pu être mis à jour.".to_owned()
    })
}

/// « Appuie sur Entrée » à la fin d'une dictée appuie sur Entrée.
#[tauri::command]
#[specta::specta]
pub fn change_press_enter_command_setting(app: AppHandle, enabled: bool) {
    let mut settings = get_settings(&app);
    settings.press_enter_command = enabled;
    write_settings(&app, settings);
}

/// L'état actuel de la barre, pour une fenêtre qui s'ouvre en cours de session.
#[tauri::command]
#[specta::specta]
pub fn overlay_get_state() -> OverlayState {
    crate::overlay::current_bar_state()
}

/// « Masquer une heure ».
#[tauri::command]
#[specta::specta]
pub fn overlay_hide_for_an_hour(app: AppHandle) {
    crate::overlay::hide_bar_for_an_hour(&app);
}

/// Réaffiche la barre avant la fin de l'heure.
#[tauri::command]
#[specta::specta]
pub fn overlay_show_again(app: AppHandle) {
    crate::overlay::show_bar_again(&app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_info_reflects_the_disk_and_the_choice() {
        let model = &catalog::LLM_MODELS[0];
        let info = model_info(model, false, true, 1024, model.id);
        assert_eq!(info.id, model.id);
        assert_eq!(info.size_bytes, model.size_bytes);
        assert!(info.downloading);
        assert_eq!(info.partial_bytes, 1024);
        assert!(info.selected);

        let done = model_info(model, true, true, 1024, "autre");
        assert!(done.downloaded);
        assert!(!done.downloading);
        assert_eq!(done.partial_bytes, 0);
        assert!(!done.selected);
    }

    #[test]
    fn model_info_serializes_in_camel_case() {
        let json =
            serde_json::to_value(model_info(&catalog::LLM_MODELS[1], false, false, 0, "")).unwrap();
        assert!(json.get("sizeBytes").is_some());
        assert!(json.get("partialBytes").is_some());
    }

    #[test]
    fn unknown_models_are_refused() {
        assert!(find_model("inconnu").is_err());
        assert!(find_model(catalog::DEFAULT_LLM_MODEL_ID).is_ok());
    }
}
