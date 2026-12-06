use crate::managers::model::{ModelInfo, ModelManager, RetiredModel, LANGUAGE_DETECTOR_ID};
use crate::managers::transcription::{ModelStateEvent, TranscriptionManager};
use crate::notices::{self, NoticeSource};
use crate::settings::{get_settings, write_settings, ModelUnloadTimeout};
use log::error;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

#[tauri::command]
#[specta::specta]
pub async fn get_available_models(
    model_manager: State<'_, Arc<ModelManager>>,
) -> Result<Vec<ModelInfo>, String> {
    Ok(model_manager.get_available_models())
}

#[tauri::command]
#[specta::specta]
pub async fn get_model_info(
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<Option<ModelInfo>, String> {
    Ok(model_manager.get_model_info(&model_id))
}

/// Réexamine les sources locales (dossier des modèles perso + cache HF partagé)
/// pour trouver les modèles ajoutés depuis le lancement
#[tauri::command]
#[specta::specta]
pub async fn rescan_local_models(
    model_manager: State<'_, Arc<ModelManager>>,
) -> Result<(), String> {
    let mm = model_manager.inner().clone();
    tokio::task::spawn_blocking(move || mm.rescan_local_models())
        .await
        .map_err(|e| format!("La recherche des modèles s'est interrompue : {e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn download_model(
    app_handle: AppHandle,
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<(), String> {
    let result = model_manager.download_model(&model_id).await.map_err(|e| {
        // On journalise en plus d'émettre : les échecs de téléchargement étaient
        // historiquement impossibles à diagnostiquer faute de logs (#1579). La cause
        // est en anglais pour le log ; l'utilisateur la reçoit en français.
        error!("Model download failed for {}: {:#}", model_id, e);
        crate::voice::error_text::model_download(&e)
    });

    if let Err(ref error) = result {
        let _ = app_handle.emit(
            "model-download-failed",
            serde_json::json!({ "model_id": &model_id, "error": error }),
        );
    }

    result
}

/// Indique si le détecteur de langue est sur le disque.
#[tauri::command]
#[specta::specta]
pub fn is_language_detector_downloaded(model_manager: State<'_, Arc<ModelManager>>) -> bool {
    model_manager.language_detector_path().is_some()
}

/// Télécharge le détecteur de langue seul. Progression, fin, annulation et
/// échec passent par les événements de téléchargement de modèle, sous
/// `LANGUAGE_DETECTOR_ID`.
#[tauri::command]
#[specta::specta]
pub async fn download_language_detector(
    app_handle: AppHandle,
    model_manager: State<'_, Arc<ModelManager>>,
) -> Result<(), String> {
    let result = model_manager
        .download_language_detector()
        .await
        .map_err(|e| {
            error!("Language detector download failed: {:#}", e);
            crate::voice::error_text::model_download(&e)
        });
    if let Err(ref error) = result {
        let _ = app_handle.emit(
            "model-download-failed",
            serde_json::json!({ "model_id": LANGUAGE_DETECTOR_ID, "error": error }),
        );
    }
    result
}

#[tauri::command]
#[specta::specta]
pub fn get_retired_models(model_manager: State<'_, Arc<ModelManager>>) -> Vec<RetiredModel> {
    model_manager.get_retired_models()
}

#[tauri::command]
#[specta::specta]
pub async fn delete_retired_model(
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<(), String> {
    model_manager.delete_retired_model(&model_id).map_err(|e| {
        error!("Retired model delete failed for {}: {}", model_id, e);
        e.to_string()
    })
}

#[tauri::command]
#[specta::specta]
pub async fn delete_model(
    app_handle: AppHandle,
    model_manager: State<'_, Arc<ModelManager>>,
    transcription_manager: State<'_, Arc<TranscriptionManager>>,
    model_id: String,
) -> Result<(), String> {
    // Si on supprime le modèle actif, on le décharge et on efface le réglage
    let settings = get_settings(&app_handle);
    if settings.selected_model == model_id {
        transcription_manager.ensure_model_unlocked()?;
        // Attend la sortie du worker (après toute transcription en cours) avant
        // de supprimer le fichier : on garde donc ça hors des workers async.
        let tm = Arc::clone(&transcription_manager);
        tauri::async_runtime::spawn_blocking(move || tm.unload_model())
            .await
            .map_err(|e| format!("Impossible de libérer le modèle avant de le supprimer : {e}"))?
            .map_err(|e| format!("Impossible de libérer le modèle avant de le supprimer : {e}"))?;

        let mut settings = get_settings(&app_handle);
        settings.selected_model = String::new();
        write_settings(&app_handle, settings);
    }

    model_manager.delete_model(&model_id).map_err(|e| {
        // L'interface n'affiche qu'un message d'échec générique : la cause doit être journalisée.
        error!("Model delete failed for {}: {}", model_id, e);
        e.to_string()
    })
}

/// Logique partagée pour changer de modèle actif, utilisée à la fois par la
/// commande Tauri et par le gestionnaire du menu de la zone de notification.
///
/// Valide le modèle, met à jour le réglage enregistré et charge le modèle,
/// sauf si le délai de déchargement vaut "Immediately" (le modèle sera alors
/// chargé à la demande lors de la prochaine transcription).
pub fn switch_active_model(app: &AppHandle, model_id: &str) -> Result<(), String> {
    let model_manager = app.state::<Arc<ModelManager>>();
    let transcription_manager = app.state::<Arc<TranscriptionManager>>();
    transcription_manager.ensure_model_unlocked()?;

    // Réserve atomiquement le créneau de chargement, contre les chargements concurrents
    // (double clic dans la zone de notification, commandes qui se chevauchent). Le garde
    // remet le drapeau à zéro au drop (y compris retours anticipés, erreurs et paniques).
    let _loading_guard = transcription_manager.try_start_loading().ok_or_else(|| {
        "Un modèle est déjà en cours de chargement. Réessaie dans un instant.".to_string()
    })?;

    // Vérifie que le modèle existe et est disponible
    let model_info = model_manager
        .get_model_info(model_id)
        .ok_or_else(|| format!("Modèle introuvable : {model_id}"))?;

    if !model_info.is_downloaded {
        return Err(format!(
            "Le modèle {} n'est pas téléchargé.",
            model_info.name
        ));
    }

    let settings = get_settings(app);
    let unload_timeout = settings.model_unload_timeout;
    let old_model = settings.selected_model.clone();

    // Enregistre tôt la nouvelle sélection pour que le front voie le bon modèle
    // quand il réagit aux événements émis par load_model.
    let mut settings = settings;
    settings.selected_model = model_id.to_string();

    write_settings(app, settings);

    // Pas de chargement anticipé si le déchargement vaut "Immediately" : le modèle
    // sera chargé à la demande lors de la prochaine transcription.
    if unload_timeout == ModelUnloadTimeout::Immediately {
        // Prévient le front : load_model ne sera pas appelé, donc aucun événement
        // ne serait émis autrement.
        let _ = app.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "selection_changed".to_string(),
                model_id: Some(model_id.to_string()),
                model_name: Some(model_info.name.clone()),
                error: None,
            },
        );
        log::info!(
            "Model selection changed to {} (not loading — unload set to Immediately).",
            model_id
        );
        return Ok(());
    }

    // Charge le modèle. En cas d'échec, rétablit la sélection enregistrée.
    if let Err(e) = transcription_manager.load_model(model_id) {
        notices::raise(
            app,
            transcription_manager.model_load_notice(model_id, &e, NoticeSource::Model),
        );
        let mut settings = get_settings(app);
        settings.selected_model = old_model;
        write_settings(app, settings);
        return Err(e.to_string());
    }

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn set_active_model(
    app_handle: AppHandle,
    _model_manager: State<'_, Arc<ModelManager>>,
    _transcription_manager: State<'_, Arc<TranscriptionManager>>,
    model_id: String,
) -> Result<(), String> {
    switch_active_model(&app_handle, &model_id)
}

#[tauri::command]
#[specta::specta]
pub async fn get_current_model(app_handle: AppHandle) -> Result<String, String> {
    let settings = get_settings(&app_handle);
    Ok(settings.selected_model)
}

#[tauri::command]
#[specta::specta]
pub async fn get_transcription_model_status(
    transcription_manager: State<'_, Arc<TranscriptionManager>>,
) -> Result<Option<String>, String> {
    Ok(transcription_manager.get_current_model())
}

#[tauri::command]
#[specta::specta]
pub async fn is_model_loading(
    transcription_manager: State<'_, Arc<TranscriptionManager>>,
) -> Result<bool, String> {
    // Vérifie si le gestionnaire de transcription a un modèle chargé
    let current_model = transcription_manager.get_current_model();
    Ok(current_model.is_none())
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_download(
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<(), String> {
    model_manager
        .cancel_download(&model_id)
        .map_err(|e| e.to_string())
}
