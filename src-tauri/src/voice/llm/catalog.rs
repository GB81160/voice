//! Les LLM locaux que Voice peut faire tourner, et où `llama-server` et les fichiers
//! GGUF sont cherchés.
//!
//! Disposition en production : `llama-server.exe` et ses DLL sont livrés avec l'app comme
//! ressources Tauri (`$RESOURCE/llama/`, voir `bundle.resources` dans
//! `tauri.conf.json`) ; les fichiers GGUF sont téléchargés à la demande dans
//! `models/llm/` sous le dossier de données de l'app (compatible `crate::portable`), à
//! côté des modèles de transcription. Les builds de développement cherchent aussi dans
//! le `.cache/` du dépôt (le build de llama.cpp et les modèles du banc d'essai),
//! et les variables `VOICE_LLAMA_DIR` / `VOICE_LLM_MODELS_DIR` priment sur
//! tout le reste.

use serde::Serialize;
use specta::Type;
use std::path::{Path, PathBuf};

/// Un LLM proposé pour le nettoyage et le mode commande.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LlmModel {
    /// Id stable enregistré dans les réglages.
    pub id: &'static str,
    /// Nom affiché dans l'interface.
    pub name: &'static str,
    /// Nom du fichier GGUF.
    pub file: &'static str,
    /// Dépôt Hugging Face du fichier.
    pub repo: &'static str,
    /// Commit auquel le fichier et son hash sont épinglés.
    pub revision: &'static str,
    /// SHA-256 du fichier (l'id d'objet LFS sur Hugging Face).
    pub sha256: &'static str,
    /// Taille exacte du fichier en octets.
    pub size_bytes: u64,
}

impl LlmModel {
    /// URL de téléchargement, épinglée à `revision`.
    #[must_use]
    pub fn url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repo, self.revision, self.file
        )
    }
}

/// Choix du 4 décembre 2026 : français natif. Le banc d'essai
/// provisoire plaçait K2 Horizon devant (30/30 contre 27/30 sur de la voix synthétique) ; les
/// 100 dictées enregistrées trancheront.
pub const DEFAULT_LLM_MODEL_ID: &str = "ministral-3-8b-instruct-2512";

/// Tous les LLM que Voice propose, celui par défaut en premier.
pub const LLM_MODELS: [LlmModel; 3] = [
    LlmModel {
        id: DEFAULT_LLM_MODEL_ID,
        name: "Ministral 3 8B Instruct",
        file: "Ministral-3-8B-Instruct-2512-Q4_K_M.gguf",
        repo: "mistralai/Ministral-3-8B-Instruct-2512-GGUF",
        revision: "0102285ad796bd99af90f58de616092e5630e970",
        sha256: "33e7a72cf5e6e2cfc2f2847075acc013d68bba023e35310cef86b5cf8fdca761",
        size_bytes: 5_198_911_904,
    },
    LlmModel {
        id: "k2-horizon-7b",
        name: "K2 Horizon 7B",
        file: "K2-Horizon-7B-Q4_K_M.gguf",
        repo: "IFM/K2-Horizon-7B-GGUF",
        revision: "d263b697e5b882110bba9f7213107e8c2368ef34",
        sha256: "eb89c15a0ae9712be2ee462bf43802de14200f20f93b73da6eb68c2ebdd28e4e",
        size_bytes: 5_592_217_984,
    },
    LlmModel {
        id: "lfm3-1.7b",
        name: "LFM3 1.7B",
        file: "LFM3-1.7B-Q4_K_M.gguf",
        repo: "LiquidAI/LFM3-1.7B-GGUF",
        revision: "cd0c74c575b5c416f3011b5b4c298077f26ca8c2",
        sha256: "3793e1e6e2266919d6e015287221b41100175a98eddaba92e111aed3b05c93c4",
        size_bytes: 1_099_627_808,
    },
];

/// Dossier de `llama-server` et de ses DLL, relatif au dossier des ressources.
pub const LLAMA_DIR: &str = "llama";
/// Dossier des fichiers GGUF des LLM, relatif au dossier de données de l'app.
pub const LLM_MODELS_DIR: &str = "models/llm";
/// Build de llama.cpp utilisé en développement (`.cache/llama/<build>`).
pub const DEV_LLAMA_BUILD: &str = "b12951";

#[cfg(windows)]
pub const LLAMA_SERVER_EXE: &str = "llama-server.exe";
#[cfg(not(windows))]
pub const LLAMA_SERVER_EXE: &str = "llama-server";

/// Le modèle portant cet id, si Voice le propose.
#[must_use]
pub fn find(id: &str) -> Option<&'static LlmModel> {
    LLM_MODELS.iter().find(|model| model.id == id)
}

/// Le modèle portant cet id, ou celui par défaut pour un id inconnu.
#[must_use]
pub fn find_or_default(id: &str) -> &'static LlmModel {
    find(id).unwrap_or(&LLM_MODELS[0])
}

/// Où chercher, du plus spécifique au moins spécifique.
#[derive(Clone, Debug, Default)]
pub struct SearchRoots {
    /// `VOICE_LLAMA_DIR` : dossier contenant `llama-server`.
    pub llama_override: Option<PathBuf>,
    /// `VOICE_LLM_MODELS_DIR` : dossier contenant les fichiers GGUF.
    pub models_override: Option<PathBuf>,
    /// Le dossier des ressources de l'app (`$RESOURCE`).
    pub resources: Option<PathBuf>,
    /// Le dossier de données de l'app.
    pub app_data: Option<PathBuf>,
    /// Le dossier `.cache` du dépôt, dans les builds de développement seulement.
    pub dev_cache: Option<PathBuf>,
}

impl SearchRoots {
    /// Racines pour ce processus : surcharges de l'environnement, dossiers des ressources
    /// et des données de l'app, et cache du dépôt en build debug.
    #[must_use]
    pub fn for_app(resources: Option<PathBuf>, app_data: Option<PathBuf>) -> Self {
        let dev_cache = cfg!(debug_assertions).then(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join(".cache")
        });
        Self {
            llama_override: std::env::var_os("VOICE_LLAMA_DIR").map(PathBuf::from),
            models_override: std::env::var_os("VOICE_LLM_MODELS_DIR").map(PathBuf::from),
            resources,
            app_data,
            dev_cache,
        }
    }

    /// Chemins candidats de `llama-server`, dans l'ordre de recherche.
    #[must_use]
    pub fn server_candidates(&self) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(dir) = &self.llama_override {
            candidates.push(dir.join(LLAMA_SERVER_EXE));
        }
        if let Some(dir) = &self.resources {
            candidates.push(dir.join(LLAMA_DIR).join(LLAMA_SERVER_EXE));
        }
        if let Some(dir) = &self.dev_cache {
            candidates.push(
                dir.join("llama")
                    .join(DEV_LLAMA_BUILD)
                    .join(LLAMA_SERVER_EXE),
            );
        }
        candidates
    }

    /// Chemins candidats d'un fichier GGUF, dans l'ordre de recherche.
    #[must_use]
    pub fn model_candidates(&self, file: &str) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(dir) = &self.models_override {
            candidates.push(dir.join(file));
        }
        if let Some(dir) = &self.app_data {
            candidates.push(dir.join(LLM_MODELS_DIR).join(file));
        }
        if let Some(dir) = &self.dev_cache {
            candidates.push(dir.join("bench-models").join(file));
        }
        candidates
    }
}

/// Le premier candidat qui est un fichier existant.
#[must_use]
pub fn first_existing(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|path| path.is_file()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_is_first_and_ids_are_unique() {
        assert_eq!(LLM_MODELS[0].id, DEFAULT_LLM_MODEL_ID);
        for (i, model) in LLM_MODELS.iter().enumerate() {
            assert!(std::path::Path::new(model.file)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf")));
            assert!(LLM_MODELS[i + 1..].iter().all(|other| other.id != model.id));
        }
    }

    #[test]
    fn downloads_are_pinned_and_hashed() {
        for model in &LLM_MODELS {
            assert_eq!(model.revision.len(), 40, "{}", model.id);
            assert_eq!(model.sha256.len(), 64, "{}", model.id);
            assert!(model.sha256.chars().all(|c| c.is_ascii_hexdigit()));
            assert!(model.size_bytes > 500_000_000);
            assert!(model.url().starts_with("https://huggingface.co/"));
            assert!(model.url().ends_with(&format!("/{}", model.file)));
        }
        let roots = SearchRoots {
            app_data: Some(PathBuf::from("data")),
            ..SearchRoots::default()
        };
        // `ModelManager::llm_models_dir` télécharge dans `<app data>/models/llm`.
        assert!(roots
            .model_candidates("x.gguf")
            .contains(&Path::new("data").join("models").join("llm").join("x.gguf")));
    }

    #[test]
    fn unknown_ids_fall_back_to_the_default() {
        assert_eq!(find_or_default("k2-horizon-7b").id, "k2-horizon-7b");
        assert_eq!(find_or_default("gpt-4o").id, DEFAULT_LLM_MODEL_ID);
        assert!(find("gpt-4o").is_none());
    }

    #[test]
    fn overrides_come_before_app_folders_and_the_dev_cache() {
        let roots = SearchRoots {
            llama_override: Some(PathBuf::from("o")),
            models_override: Some(PathBuf::from("m")),
            resources: Some(PathBuf::from("res")),
            app_data: Some(PathBuf::from("data")),
            dev_cache: Some(PathBuf::from("cache")),
        };
        assert_eq!(
            roots.server_candidates(),
            vec![
                Path::new("o").join(LLAMA_SERVER_EXE),
                Path::new("res").join("llama").join(LLAMA_SERVER_EXE),
                Path::new("cache")
                    .join("llama")
                    .join(DEV_LLAMA_BUILD)
                    .join(LLAMA_SERVER_EXE),
            ]
        );
        assert_eq!(
            roots.model_candidates("x.gguf"),
            vec![
                Path::new("m").join("x.gguf"),
                Path::new("data").join("models/llm").join("x.gguf"),
                Path::new("cache").join("bench-models").join("x.gguf"),
            ]
        );
    }

    #[test]
    fn the_first_existing_file_wins() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent.gguf");
        let present = dir.path().join("present.gguf");
        std::fs::write(&present, b"gguf").unwrap();
        assert_eq!(
            first_existing(&[missing.clone(), present.clone()]),
            Some(present)
        );
        assert_eq!(first_existing(&[missing]), None);
        // Un dossier qui porte le bon nom n'est pas un fichier.
        assert_eq!(first_existing(&[dir.path().to_path_buf()]), None);
    }
}
