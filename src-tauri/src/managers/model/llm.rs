//! Voice : téléchargements des LLM locaux (`voice::llm::catalog`) via le
//! téléchargeur HTTP de `ModelManager`, avec reprise et vérification SHA-256.
//!
//! Les LLM restent hors de `available_models`, qui ne liste que les modèles de
//! transcription (accueil, sélecteur de modèle, chargeur de transcription), mais
//! partagent sa mécanique de téléchargement : les mêmes événements de progression,
//! de vérification et d'annulation (`model-download-progress`, `model-download-complete`,
//! `model-download-cancelled`) avec l'id du LLM comme `model_id`, et le même
//! `cancel_download`. Les fichiers atterrissent dans `<models dir>/llm/`, que l'examen
//! des modèles de transcription ignore (il ne lit que les fichiers au premier niveau).
#![warn(clippy::pedantic)]

use super::download::HttpDownloadOutcome;
use super::{ModelManager, ProgressTarget};
use crate::voice::llm::catalog::LlmModel;
use anyhow::Result;
use hf_hub::api::tokio::CancellationToken;
use std::fs;
use std::path::{Path, PathBuf};
use tauri::Emitter;

/// Où le téléchargement partiel d'un modèle est gardé entre deux tentatives.
#[must_use]
pub fn partial_path(dir: &Path, model: &LlmModel) -> PathBuf {
    dir.join(format!("{}.partial", model.file))
}

/// Retire le jeton d'annulation de `id`, quelle que soit la fin du téléchargement.
struct CancelGuard<'a> {
    manager: &'a ModelManager,
    id: &'a str,
}

impl Drop for CancelGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut flags) = self.manager.cancel_flags.lock() {
            flags.remove(self.id);
        }
    }
}

impl ModelManager {
    /// Dossier des LLM téléchargés.
    #[must_use]
    pub fn llm_models_dir(&self) -> PathBuf {
        self.models_dir.join("llm")
    }

    /// Indique si `model` est en cours de téléchargement.
    #[must_use]
    pub fn is_llm_downloading(&self, model: &LlmModel) -> bool {
        self.cancel_flags
            .lock()
            .is_ok_and(|flags| flags.contains_key(model.id))
    }

    /// Octets de `model` déjà téléchargés et gardés pour la reprise.
    #[must_use]
    pub fn llm_partial_bytes(&self, model: &LlmModel) -> u64 {
        partial_path(&self.llm_models_dir(), model)
            .metadata()
            .map_or(0, |m| m.len())
    }

    /// Télécharge `model` dans [`Self::llm_models_dir`], en reprenant un fichier
    /// partiel et en vérifiant taille et SHA-256. Renvoie `Ok(false)` quand
    /// l'utilisateur a annulé (le fichier partiel est gardé).
    ///
    /// # Errors
    /// Quand un téléchargement du même modèle est en cours, ou que le transfert ou
    /// la vérification échoue.
    pub async fn download_llm_model(&self, model: &LlmModel) -> Result<bool> {
        let dir = self.llm_models_dir();
        let target = dir.join(model.file);
        if target.is_file() {
            let _ = self.app_handle.emit("model-download-complete", model.id);
            return Ok(true);
        }
        fs::create_dir_all(&dir)?;
        let cancel_token = CancellationToken::new();
        {
            let mut flags = self
                .cancel_flags
                .lock()
                .map_err(|_| anyhow::anyhow!("download registry poisoned"))?;
            if flags.contains_key(model.id) {
                anyhow::bail!("{} is already downloading", model.id);
            }
            flags.insert(model.id.to_owned(), cancel_token.clone());
        }
        let _guard = CancelGuard {
            manager: self,
            id: model.id,
        };
        let partial = partial_path(&dir, model);
        tracing::info!(model = model.id, "téléchargement du LLM");
        let outcome = self
            .download_http_resumable(
                &ProgressTarget::own(model.id),
                &model.url(),
                &partial,
                Some(model.size_bytes),
                Some(model.sha256),
                &cancel_token,
            )
            .await?;
        match outcome {
            HttpDownloadOutcome::Cancelled => {
                tracing::info!(model = model.id, "téléchargement du LLM annulé");
                Ok(false)
            }
            HttpDownloadOutcome::Completed => {
                fs::rename(&partial, &target)?;
                tracing::info!(model = model.id, "LLM téléchargé et vérifié");
                let _ = self.app_handle.emit("model-download-complete", model.id);
                Ok(true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::llm::catalog::LLM_MODELS;

    #[test]
    fn the_partial_sits_next_to_the_model() {
        let model = &LLM_MODELS[0];
        assert_eq!(
            partial_path(Path::new("llm"), model),
            Path::new("llm").join(format!("{}.partial", model.file))
        );
    }
}
