//! LLM local pour le nettoyage des dictées et le mode commande.
//!
//! `llama-server` (build Vulkan officiel de llama.cpp) tourne comme processus
//! enfant sur 127.0.0.1 ; rien n'est lié dans le binaire de Voice. Voir
//! [`manager::LlmManager`] pour son cycle de vie et [`prompt`] pour les prompts.

pub mod catalog;
pub mod manager;
pub mod output;
pub mod prompt;
pub mod server;
pub mod summary;

use std::path::PathBuf;
use tauri::{AppHandle, Manager};
use thiserror::Error;

pub use manager::LlmManager;

/// Pourquoi le LLM n'a pas pu répondre. Les messages sont en français : certains
/// arrivent jusqu'à l'interface via `LlmStatus`.
#[derive(Debug, Error)]
pub enum LlmError {
    #[error("Le moteur de mise en forme est introuvable ({})", .0.display())]
    ServerMissing(PathBuf),
    #[error("le modèle de mise en forme n'est pas téléchargé ({})", .0.display())]
    ModelMissing(PathBuf),
    #[error("Le moteur de mise en forme n'a pas pu démarrer : {0}")]
    Spawn(#[source] std::io::Error),
    #[error("le modèle de mise en forme n'a pas répondu à temps")]
    Timeout,
    #[error("requête au modèle de mise en forme impossible : {0}")]
    Http(String),
    #[error("réponse du modèle de mise en forme illisible")]
    BadResponse,
    #[error("réponse du modèle de mise en forme tronquée")]
    Truncated,
    #[error("réponse du modèle de mise en forme vide")]
    Empty,
    #[error("réponse écartée : elle ne correspond pas à la dictée")]
    Implausible,
    #[error("Le moteur de mise en forme s'est arrêté pendant le chargement du modèle")]
    Exited,
    #[error("Voice est en cours d'arrêt")]
    ShuttingDown,
    #[error("seul un serveur local (127.0.0.1) est accepté")]
    NotLoopback,
}

/// Crée le `LlmManager`, le place dans l'état de Tauri et, quand le nettoyage
/// est activé et que le modèle est là, commence à le charger pour que la première dictée
/// ne l'attende pas.
pub fn init(app: &AppHandle) {
    let app_data = crate::portable::app_data_dir(app)
        .map_err(|error| tracing::warn!(%error, "dossier de données introuvable pour le LLM"))
        .ok();
    let resources = app
        .path()
        .resource_dir()
        .map_err(|error| tracing::warn!(%error, "dossier des ressources introuvable"))
        .ok();
    let roots = catalog::SearchRoots::for_app(resources, app_data);
    let model_id = crate::settings::get_settings(app).llm_model;
    let manager = LlmManager::new(roots, &model_id);
    tracing::info!(
        model = %manager.model_id(),
        prompts = prompt::PROMPTS_VERSION,
        "LLM local prêt à démarrer"
    );
    if !manager.is_available() {
        tracing::info!(model = %manager.model_id(), "LLM absent : la dictée sera collée sans mise en forme");
    } else if cleanup_enabled(app) {
        manager.prewarm();
    }
    app.manage(manager);
}

/// Indique si le niveau de nettoyage (Style) est autre que `none`.
pub fn cleanup_enabled(app: &AppHandle) -> bool {
    use crate::voice::store::{style::StyleCleanupLevel, VoiceStore};
    app.try_state::<std::sync::Arc<VoiceStore>>()
        .and_then(|store| store.style().ok())
        .is_none_or(|style| style.cleanup_level != StyleCleanupLevel::None)
}

/// Le gestionnaire, une fois [`init`] exécuté.
#[must_use]
pub fn manager(app: &AppHandle) -> Option<LlmManager> {
    app.try_state::<LlmManager>()
        .map(|state| state.inner().clone())
}

/// Tue le serveur ; appelé quand Voice se ferme.
pub fn shutdown(app: &AppHandle) {
    if let Some(manager) = manager(app) {
        manager.shutdown();
    }
}
