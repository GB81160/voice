//! Le catalogue de modèles embarqué, hors ligne.
//!
//! `catalog.json` est le catalogue propre à Voice : les modèles qu'il propose,
//! avec révisions épinglées, fichiers par quantification et résultats de
//! banc. Il est compilé dans le binaire, si bien que la liste des modèles
//! s'affiche sans aucun accès réseau. Les fichiers se téléchargent depuis
//! Hugging Face, à la demande de l'utilisateur.
//!
//! Chaque entrée est normalisée en [`ModelDescriptor`], la même forme indépendante de
//! la source que produisent toutes les autres sources (découverte HF, examen du disque,
//! l'ancienne table) : le catalogue n'est donc « qu'une source de plus ». Ses capacités
//! explicites deviennent un [`CapabilityProbe`] avec des valeurs `Some(..)` sûres ; le
//! `GgufHeaderProber` d'exécution a la même forme, avec `None` quand un en-tête omet une
//! clé, d'où leur interchangeabilité (le catalogue est une sonde précalculée).

use std::collections::{BTreeSet, HashMap, HashSet};

use once_cell::sync::Lazy;
use serde::Deserialize;

use crate::managers::model::{default_quant_file, ModelDescriptor, ModelSource, QuantFile};
use crate::managers::model_capabilities::{CapabilityProbe, Compatibility};

/// Schéma de catalogue que ce chargeur comprend. Les champs ajoutés sont ignorés.
const SCHEMA: u32 = 2;

/// Ordre de la liste et badge de recommandation, par id de catalogue.
/// `(id, rang, recommandé)` : rang plus petit = plus haut. Classement de
/// Voice (Cohere Transcribe en tête), voir `voice::catalog`.
const RANKING: &[(&str, u32, bool)] = crate::voice::catalog::RANKING;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogRoot {
    schema: u32,
    /// La version de transcribe.cpp à partir de laquelle le catalogue a été construit.
    #[cfg_attr(not(test), allow(dead_code))]
    transcribe_cpp: String,
    models: Vec<CatalogModel>,
    /// Id de catalogue du détecteur de langue parlée, pour les modèles de transcription
    /// qui n'ont pas leur propre détection de langue.
    #[serde(default)]
    language_detector: Option<String>,
    /// Résultats de banc indexés par id de catalogue.
    #[serde(default)]
    results: HashMap<String, ModelResults>,
}

/// Un modèle tel qu'écrit dans `catalog.json`. Seuls les champs dont Voice a besoin
/// sont déclarés ; serde ignore le reste (licence, paramètres, …).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    /// Id de paquet stable : le nom du dépôt HF sans `-gguf`.
    id: String,
    name: String,
    /// Texte éditorial ; vide pour les modèles non sélectionnés.
    description: String,
    /// Id du dépôt HF, ex. `handy-computer/canary-1b-v2-gguf`.
    repository: String,
    /// Commit sur lequel les fichiers sont épinglés ; l'acquisition HF l'utilise.
    revision: String,
    /// L'architecture du chargeur (`general.architecture`).
    family: String,
    languages: Vec<String>,
    capabilities: CatalogCaps,
    /// Clé du fichier par défaut dans `files`.
    quant: String,
    /// `asr`, `langid`, `vad` ou `diarize` ; seuls les modèles `asr` transcrivent.
    role: String,
    /// Plus ancienne version de transcribe.cpp capable de charger ces fichiers.
    #[cfg_attr(not(test), allow(dead_code))]
    min_engine: Option<String>,
    /// Tous les fichiers publiés, indexés par quantification.
    files: HashMap<String, CatalogFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogCaps {
    streaming: bool,
    translate: bool,
    language_detection: bool,
    #[serde(default)]
    timestamps: bool,
}

#[derive(Deserialize)]
struct CatalogFile {
    filename: String,
    size: u64,
}

#[derive(Deserialize, Default)]
struct ModelResults {
    /// Pourcentage d'erreur par identité de langue, mesuré à la quantification par défaut.
    #[serde(default)]
    accuracy: HashMap<String, AccuracyCell>,
    #[serde(default)]
    performance: Performance,
}

#[derive(Deserialize)]
struct AccuracyCell {
    error: f64,
}

#[derive(Deserialize, Default)]
struct Performance {
    /// Facteur temps réel sur le GPU du banc (Vulkan).
    accelerated: Option<f64>,
    cpu: Option<f64>,
}

impl CatalogModel {
    fn default_file(&self) -> Option<&CatalogFile> {
        self.files.get(&self.quant)
    }

    /// Seuls les modèles de transcription dont le fichier par défaut est à
    /// la racine du dépôt sont proposés (dossier de modèles à plat).
    fn is_offered(&self) -> bool {
        self.role == "asr"
            && self
                .default_file()
                .is_some_and(|file| !file.filename.contains('/'))
    }

    /// Fichiers classés du plus gros au plus petit, pour que la liste aille de F32 → Q4 comme le dépôt HF.
    fn quant_files(&self) -> Vec<QuantFile> {
        let mut files: Vec<QuantFile> = self
            .files
            .iter()
            .map(|(quant, file)| QuantFile {
                filename: file.filename.clone(),
                quant: quant.clone(),
                size_bytes: file.size,
            })
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.size_bytes));
        files
    }
}

// ───────────────────────── scores ─────────────────────────
// Les barres 0–100 de la liste, tirées des bancs du paquet avec les formules
// qu'utilisait le générateur précédent.

/// vitesse = 100·(1 − e^(−rtf/8)), qui croît vers 100.
const SPEED_SCALE: f64 = 8.0;
/// précision = 100·e^(−error/15), qui décroît depuis 100.
const ACCURACY_SCALE: f64 = 15.0;
/// Pas de vitesse mesurée au banc (trop lourd à mesurer) : on suppose lent.
const SPEED_FLOOR: f64 = 10.0;

fn speed_score(results: Option<&ModelResults>) -> f32 {
    let rtf = results.and_then(|r| r.performance.accelerated.or(r.performance.cpu));
    let score = match rtf {
        Some(rtf) if rtf > 0.0 => 100.0 * (1.0 - (-rtf / SPEED_SCALE).exp()),
        _ => SPEED_FLOOR,
    };
    score.round() as f32
}

/// Précision sur l'anglais quand elle est mesurée, sinon sur la première langue du modèle.
fn accuracy_score(model: &CatalogModel, results: Option<&ModelResults>) -> f32 {
    let Some(results) = results else {
        return 0.0;
    };
    let headline = std::iter::once("en".to_string())
        .chain(model.languages.first().map(|l| language_identity(l)))
        .find_map(|language| results.accuracy.get(&language));
    headline
        .map(|cell| (100.0 * (-cell.error / ACCURACY_SCALE).exp()).round() as f32)
        .unwrap_or(0.0)
}

/// L'identité de langue du paquet (son `languageIdentity`) : code de base, avec
/// les alias qu'utilisent les clés de ses bancs.
pub(crate) fn language_identity(language: &str) -> String {
    crate::managers::model::canonical_language_code(&language.to_ascii_lowercase()).to_string()
}

// ───────────────────────── descriptions ─────────────────────────

/// Une ligne factuelle pour les modèles sans texte éditorial dans le paquet.
fn generated_description(model: &CatalogModel) -> String {
    let mut features = Vec::new();
    if model.capabilities.translate {
        features.push("translation");
    }
    if model.capabilities.language_detection {
        features.push("auto language detection");
    }
    if model.capabilities.streaming {
        features.push("streaming");
    }
    if model.capabilities.timestamps {
        features.push("timestamps");
    }

    let languages: BTreeSet<String> = model
        .languages
        .iter()
        .map(|l| language_identity(l))
        .collect();
    let base = if languages.len() > 1 {
        format!("{}-language speech-to-text", languages.len())
    } else {
        let name = match languages.iter().next().map(String::as_str) {
            None | Some("en") => "English",
            Some("ar") => "Arabic",
            Some("ja") => "Japanese",
            Some("ko") => "Korean",
            Some("ru") => "Russian",
            Some("uk") => "Ukrainian",
            Some("vi") => "Vietnamese",
            Some("zh") => "Chinese",
            Some(other) => other,
        };
        format!("{name} speech-to-text")
    };

    if features.is_empty() {
        format!("{base}.")
    } else {
        format!("{base} with {}.", features.join(", "))
    }
}

impl From<&CatalogModel> for ModelDescriptor {
    fn from(m: &CatalogModel) -> Self {
        // Le fichier téléchargé par défaut. Son nom est intégré à l'id pour qu'une entrée
        // du catalogue entre en collision (dédoublonnage) avec le même fichier découvert plus
        // tard dans le cache HF : les deux calculent `"{repo_id}/{filename}"`.
        let files = m.quant_files();
        let default_filename = default_quant_file(&files, Some(&m.quant))
            .map(|f| f.filename.clone())
            .unwrap_or_default();
        let ranking = RANKING.iter().find(|(id, _, _)| *id == m.id);
        let results = ROOT.results.get(&m.id);

        ModelDescriptor {
            id: format!("{}/{}", m.repository, default_filename),
            source: ModelSource::HuggingFace {
                repo_id: m.repository.clone(),
                // Acquisition au commit épinglé : `resolve/<sha>` est immuable (bon pour le CDN)
                // et garantit que les octets correspondent aux empreintes du catalogue.
                revision: m.revision.clone(),
            },
            name: m.name.clone(),
            description: if m.description.is_empty() {
                generated_description(m)
            } else {
                m.description.clone()
            },
            caps: CapabilityProbe {
                verdict: Compatibility::Compatible, // publié par transcribe.cpp
                display_name: None,
                architecture: Some(m.family.clone()),
                variant: None,
                languages: Some(m.languages.clone()),
                supports_streaming: Some(m.capabilities.streaming),
                supports_translation: Some(m.capabilities.translate),
                supports_language_detect: Some(m.capabilities.language_detection),
            },
            files,
            default_quant: Some(m.quant.clone()),
            // ModelInfo et les barres de l'interface utilisent 0.0–1.0.
            speed_score: speed_score(results) / 100.0,
            accuracy_score: accuracy_score(m, results) / 100.0,
            recommended_rank: ranking.map(|(_, rank, _)| *rank),
            recommended: ranking.is_some_and(|(_, _, recommended)| *recommended),
        }
    }
}

/// Le catalogue brut analysé. Gardé en vie (pas consommé) pour que les données qui
/// restent volontairement hors de [`ModelDescriptor`] (résultats) puissent
/// être consultées à part.
static ROOT: Lazy<CatalogRoot> = Lazy::new(|| {
    let root: CatalogRoot = serde_json::from_str(include_str!("catalog.json"))
        .expect("bundled catalog.json is valid JSON matching the catalog schema");
    assert_eq!(
        root.schema, SCHEMA,
        "bundled catalog.json has an unsupported schema"
    );
    root
});

/// Modèles de transcription : le seul rôle que Voice sait charger. Les modèles d'id de
/// langue, de VAD et de diarisation sont publiés à côté mais ne produisent aucun texte.
fn transcription_models() -> impl Iterator<Item = &'static CatalogModel> {
    ROOT.models.iter().filter(|m| m.role == "asr")
}

/// Toutes les langues qu'entend un modèle de transcription du catalogue, en identités :
/// les langues que propose le sélecteur du front (son `LANGUAGES`).
static LANGUAGES: Lazy<HashSet<String>> = Lazy::new(|| {
    transcription_models()
        .flat_map(|m| m.languages.iter().map(|l| language_identity(l)))
        .collect()
});

/// Indique si le sélecteur propose cette identité de langue.
pub fn offers_language(identity: &str) -> bool {
    LANGUAGES.contains(identity)
}

/// Tous les modèles de transcription que Voice peut télécharger, normalisés en descripteurs.
pub static CATALOG: Lazy<Vec<ModelDescriptor>> = Lazy::new(|| {
    transcription_models()
        .filter(|m| m.is_offered())
        .map(ModelDescriptor::from)
        .collect()
});

/// Le détecteur de langue parlée que nomme le catalogue (`languageDetector`) : le
/// fichier à récupérer, à la quantification par défaut du catalogue, et les étiquettes
/// qu'il sait distinguer.
pub struct LanguageDetectorFile {
    pub repo_id: String,
    pub revision: String,
    pub filename: String,
    pub size_bytes: u64,
    /// Les codes propres au détecteur (`iw`, `jw`, `tl`, `no` compris).
    pub labels: Vec<String>,
}

pub static LANGUAGE_DETECTOR: Lazy<Option<LanguageDetectorFile>> = Lazy::new(|| {
    let id = ROOT.language_detector.as_deref()?;
    let model = ROOT
        .models
        .iter()
        .find(|m| m.id == id && m.role == "langid")?;
    let file = model.default_file()?;
    Some(LanguageDetectorFile {
        repo_id: model.repository.clone(),
        revision: model.revision.clone(),
        filename: file.filename.clone(),
        size_bytes: file.size,
        labels: model.languages.clone(),
    })
});

/// Le descripteur du catalogue et l'entrée `files[]` précise qui possède `filename`,
/// cherchés dans toutes les quantifications listées (pas seulement celle par défaut) de
/// chaque modèle de transcription proposé. `repo_id`, s'il est fourni, doit aussi
/// correspondre : l'examen du cache HF s'en sert pour empêcher un dépôt étranger qui
/// réutiliserait par hasard un nom de fichier du catalogue de se faire passer pour le nôtre.
pub fn file_in_catalog(
    filename: &str,
    repo_id: Option<&str>,
) -> Option<(&'static ModelDescriptor, &'static QuantFile)> {
    let catalog: &'static Vec<ModelDescriptor> = Lazy::force(&CATALOG);
    catalog.iter().find_map(|d| {
        if let Some(repo) = repo_id {
            match &d.source {
                ModelSource::HuggingFace { repo_id: r, .. } if r == repo => {}
                _ => return None,
            }
        }
        d.files
            .iter()
            .find(|f| f.filename == filename)
            .map(|f| (d, f))
    })
}

/// Rang éditorial recommandé, indexé par id de descripteur (le même id que celui
/// du registre des modèles). Construit une fois à partir du catalogue.
static RANK_BY_ID: Lazy<HashMap<String, u32>> = Lazy::new(|| {
    CATALOG
        .iter()
        .filter_map(|d| d.recommended_rank.map(|r| (d.id.clone(), r)))
        .collect()
});

/// Rang recommandé pour un id de modèle (plus petit = plus prioritaire). Renvoie
/// `u32::MAX` pour les ids non classés ou inconnus, pour qu'ils finissent en dernier dans un tri croissant.
pub fn rank_of(model_id: &str) -> u32 {
    RANK_BY_ID.get(model_id).copied().unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managers::model_capabilities::KNOWN_ARCHES;

    #[test]
    fn catalog_parses_and_offers_models() {
        assert!(!CATALOG.is_empty(), "bundled catalog should offer models");
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<&str> = CATALOG.iter().map(|d| d.id.as_str()).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(before, ids.len(), "catalog descriptor ids must be unique");
    }

    /// Voice : la langue est toujours le français, donc le catalogue ne nomme aucun
    /// détecteur et rien n'en télécharge.
    #[test]
    fn names_no_language_detector() {
        assert!(LANGUAGE_DETECTOR.is_none());
    }

    /// Voice : exactement les trois modèles proposés, pas de Whisper.
    #[test]
    fn offers_exactly_voices_models() {
        let mut offered: Vec<&str> = transcription_models()
            .filter(|m| m.is_offered())
            .map(|m| m.id.as_str())
            .collect();
        offered.sort_unstable();
        let mut expected = crate::voice::catalog::ASR_MODEL_IDS.to_vec();
        expected.sort_unstable();
        assert_eq!(offered, expected);
        assert_eq!(CATALOG.len(), expected.len());
        assert!(ROOT.models.iter().all(|m| m.family != "whisper"));
        for d in CATALOG.iter() {
            assert!(
                crate::voice::catalog::is_offered_registry_id(&d.id),
                "{} must pass Voice's registry filter",
                d.id
            );
            assert!(
                d.caps
                    .languages
                    .as_ref()
                    .is_some_and(|l| l.iter().any(|l| l == "fr")),
                "{} must hear French",
                d.id
            );
        }
    }

    /// Voice : Cohere Transcribe est listé en premier, avec un badge.
    #[test]
    fn cohere_is_the_recommended_default() {
        let default = CATALOG
            .iter()
            .min_by_key(|d| d.recommended_rank.unwrap_or(u32::MAX))
            .expect("catalog offers models");
        assert!(default
            .id
            .starts_with("handy-computer/cohere-transcribe-03-2026-gguf/"));
        assert!(default.recommended);
        assert_eq!(rank_of(&default.id), 1);
    }

    #[test]
    fn only_transcription_models_are_loaded() {
        // Les modèles d'id de langue (ecapa_tdnn), de VAD (silero_vad) et de diarisation
        // (sortformer) sont publiés mais ne produisent aucun texte de transcription.
        for arch in ["ecapa_tdnn", "silero_vad", "sortformer"] {
            assert!(
                CATALOG
                    .iter()
                    .all(|d| d.caps.architecture.as_deref() != Some(arch)),
                "{arch} must not be in the transcription catalog"
            );
        }
    }

    #[test]
    fn all_flat_asr_models_are_offered_at_the_package_default() {
        for m in transcription_models()
            .filter(|m| m.default_file().is_some_and(|f| !f.filename.contains('/')))
        {
            let id = format!("{}/{}", m.repository, m.default_file().unwrap().filename);
            let desc = CATALOG
                .iter()
                .find(|d| d.id == id)
                .expect("ASR model is offered");
            assert_eq!(desc.default_quant.as_deref(), Some(m.quant.as_str()));
            assert_eq!(m.quant, "Q8_0");
        }
    }

    #[test]
    fn scores_are_normalised_0_to_1() {
        for d in CATALOG.iter() {
            assert!((0.0..=1.0).contains(&d.speed_score), "{} speed", d.id);
            assert!((0.0..=1.0).contains(&d.accuracy_score), "{} acc", d.id);
        }
    }

    #[test]
    fn every_description_is_filled() {
        for d in CATALOG.iter() {
            assert!(!d.description.is_empty(), "{}: empty description", d.id);
        }
    }

    #[test]
    fn ranking_names_offered_models() {
        for (id, _, _) in RANKING {
            let model = transcription_models()
                .find(|m| m.id == *id)
                .unwrap_or_else(|| panic!("ranked model {id} is not in the catalog"));
            assert!(model.is_offered(), "ranked model {id} is not offered");
        }
        assert_eq!(
            CATALOG.iter().filter(|d| d.recommended).count(),
            RANKING.iter().filter(|(_, _, r)| *r).count()
        );
    }

    #[test]
    fn catalog_matches_the_linked_engine() {
        // Chaque modèle doit pouvoir être chargé par la crate transcribe-cpp qu'on lie.
        let cargo = include_str!("../../Cargo.toml");
        let engine = cargo
            .lines()
            .find_map(|line| {
                line.strip_prefix("transcribe-cpp = { version = \"")
                    .and_then(|rest| rest.split('"').next())
            })
            .expect("Cargo.toml pins a transcribe-cpp version");
        let parse = |v: &str| -> Vec<u32> {
            v.trim_start_matches('v')
                .split(['.', '-', '+'])
                .take(3)
                .map(|p| p.parse().unwrap_or(0))
                .collect()
        };
        assert!(
            parse(&ROOT.transcribe_cpp) <= parse(engine),
            "catalog built for transcribe.cpp {} but Voice links {}",
            ROOT.transcribe_cpp,
            engine
        );
        for m in transcription_models() {
            if let Some(min) = &m.min_engine {
                assert!(
                    parse(min) <= parse(engine),
                    "{} needs transcribe.cpp {min}, Voice links {engine}",
                    m.id
                );
            }
        }
    }

    #[test]
    fn catalog_architectures_are_known_to_capability_probe() {
        let missing: BTreeSet<&str> = CATALOG
            .iter()
            .filter_map(|d| d.caps.architecture.as_deref())
            .filter(|arch| !KNOWN_ARCHES.contains(arch))
            .collect();

        assert!(
            missing.is_empty(),
            "catalog architecture(s) missing from KNOWN_ARCHES: {:?}",
            missing
        );
    }

    #[test]
    fn generated_descriptions_read_naturally() {
        // Voice : le catalogue réduit n'a plus aucun modèle monolingue.
        let canary = transcription_models()
            .find(|m| m.id == "canary-1b-v2")
            .unwrap();
        assert!(generated_description(canary).contains("-language speech-to-text with"));
    }
}
