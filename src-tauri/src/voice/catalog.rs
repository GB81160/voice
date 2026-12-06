//! Les modèles que Voice propose.
//!
//! `catalog/catalog.json` est le catalogue de Voice : [`ASR_MODEL_IDS`] plus
//! les entrées hors transcription dont le code a besoin. Les tests de
//! `crate::catalog` vérifient qu'il propose exactement ces modèles.

/// Id de catalogue du modèle par défaut : le plus précis en français.
pub const DEFAULT_MODEL_ID: &str = "cohere-transcribe-03-2026";

/// Tous les modèles de transcription que Voice propose, celui par défaut en premier.
pub const ASR_MODEL_IDS: [&str; 3] = [DEFAULT_MODEL_ID, "canary-1b-v2", "parakeet-tdt-0.6b-v3"];

/// Organisation Hugging Face qui publie les fichiers GGUF.
const REPOSITORY_OWNER: &str = "handy-computer";

/// Ordre dans la liste et badge du premier lancement, par id de catalogue :
/// `(id, rank, recommended)`, rang le plus bas en premier.
pub const RANKING: &[(&str, u32, bool)] = &[
    (DEFAULT_MODEL_ID, 1, true),
    ("canary-1b-v2", 2, false),
    ("parakeet-tdt-0.6b-v3", 3, false),
];

/// Le dépôt Hugging Face d'un id de catalogue (`{owner}/{id}-gguf`).
#[must_use]
pub fn repository_of(catalog_id: &str) -> String {
    format!("{REPOSITORY_OWNER}/{catalog_id}-gguf")
}

/// Indique si un id du registre de modèles appartient à l'un des modèles proposés.
///
/// Les ids de registre des entrées du catalogue et du cache Hugging Face sont
/// `{repo_id}/{filename}` : toute quantification d'un dépôt proposé est donc gardée.
/// Les anciens ids Whisper (fichiers `.bin`, ids comme `small`) et les modèles
/// personnalisés déposés dans le dossier des modèles ne le sont pas. Les ids de dépôt
/// Hugging Face ignorent la casse, et un autre outil peut en mettre un en cache avec une autre casse.
#[must_use]
pub fn is_offered_registry_id(registry_id: &str) -> bool {
    let registry_id = registry_id.to_ascii_lowercase();
    ASR_MODEL_IDS.iter().any(|id| {
        registry_id
            .strip_prefix(&repository_of(id).to_ascii_lowercase())
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|filename| !filename.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_model_is_first_and_ranked_first() {
        assert_eq!(ASR_MODEL_IDS[0], DEFAULT_MODEL_ID);
        let best = RANKING.iter().min_by_key(|(_, rank, _)| *rank).unwrap();
        assert_eq!(best.0, DEFAULT_MODEL_ID);
        assert!(best.2, "the default model carries the recommended badge");
    }

    #[test]
    fn ranking_covers_exactly_the_offered_models() {
        let mut ranked: Vec<&str> = RANKING.iter().map(|(id, _, _)| *id).collect();
        let mut offered = ASR_MODEL_IDS.to_vec();
        ranked.sort_unstable();
        offered.sort_unstable();
        assert_eq!(ranked, offered);
    }

    #[test]
    fn repository_follows_the_publisher_naming() {
        assert_eq!(
            repository_of("canary-1b-v2"),
            "handy-computer/canary-1b-v2-gguf"
        );
    }

    #[test]
    fn offered_registry_ids_are_recognised() {
        assert!(is_offered_registry_id(
            "handy-computer/cohere-transcribe-03-2026-gguf/cohere-transcribe-03-2026-Q8_0.gguf"
        ));
        assert!(is_offered_registry_id(
            "handy-computer/parakeet-tdt-0.6b-v3-gguf/parakeet-tdt-0.6b-v3-F16.gguf"
        ));
        assert!(is_offered_registry_id(
            "handy-computer/Cohere-Transcribe-03-2026-gguf/cohere-transcribe-03-2026-Q8_0.gguf"
        ));
    }

    #[test]
    fn whisper_legacy_and_custom_ids_are_rejected() {
        for id in [
            "small",
            "turbo",
            "handy-computer/whisper-large-v3-gguf/whisper-large-v3-Q8_0.gguf",
            "my-model.gguf",
            "handy-computer/canary-1b-v2-gguf/",
            "handy-computer/canary-1b-v2-gguf-extra/model.gguf",
        ] {
            assert!(!is_offered_registry_id(id), "{id} must not be offered");
        }
    }
}
