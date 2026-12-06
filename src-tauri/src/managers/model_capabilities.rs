//! Sondage des capacités des modèles : la jonction entre l'interface des modèles de l'app
//! et « ce que ce GGUF sait réellement faire ».
//!
//! Les capacités font foi *dans le GGUF lui-même* : transcribe-cpp les lit dans les
//! métadonnées du modèle au chargement, et l'exécution réconcilie le registre avec
//! cette vérité de terrain une fois le modèle chargé : streaming, traduction,
//! détection de langue et ensemble des langues prises en charge (voir
//! [`crate::managers::model::ModelManager::set_runtime_capabilities`]). Ce
//! module couvre l'autre moitié : lire les mêmes valeurs dans l'en-tête GGUF
//! *avant* le téléchargement, pour que recherche et liste les affichent honnêtement avant un chargement.
//!
//! Tout passe par le trait [`CapabilityProber`]. Aujourd'hui, la seule
//! implémentation, [`GgufHeaderProber`], analyse directement l'en-tête d'un GGUF local
//! via [`crate::managers::gguf_meta`]. Si transcribe-cpp expose plus tard une sonde
//! limitée aux métadonnées (couvrant le streaming *déduit* façon parakeet et l'ancien
//! `.bin`), un `TranscribeCppProber` pourra se brancher derrière ce même trait
//! sans toucher à aucun appelant.

use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::Path;

use super::gguf_meta::{self, GgufError, GgufMetadata};

/// Chaînes d'architecture que transcribe-cpp sait charger : le `.name` de chaque arch sous
/// son `src/arch/`, qui est exactement la valeur stockée dans `general.architecture`.
/// À garder synchronisé avec transcribe-cpp ; une arch absente d'ici s'analyse quand même,
/// elle est juste présentée comme [`Compatibility::MaybeIncompatible`] au lieu d'être promise.
pub const KNOWN_ARCHES: &[&str] = &[
    "whisper",
    "parakeet",
    "qwen3_asr",
    "voxtral",
    "voxtral_realtime",
    "cohere",
    "cohere_asr",
    "canary",
    "canary_qwen",
    "moonshine",
    "moonshine_streaming",
    "sensevoice",
    "gigaam",
    "granite",
    "granite_speech",
    "granite_nar",
    "granite_speech_nar",
    "funasr_nano",
    "granite5_ctc",
    "medasr",
    "moss",
    "sortformer",
];

// Clés de métadonnées GGUF que transcribe-cpp écrit pour les modèles ASR.
const KEY_ARCH: &str = "general.architecture";
const KEY_NAME: &str = "general.name";
const KEY_VARIANT: &str = "stt.variant";
const KEY_LANGUAGES: &str = "general.languages";
const KEY_CAP_STREAMING: &str = "stt.capability.streaming";
const KEY_CAP_TRANSLATE: &str = "stt.capability.translate";
const KEY_CAP_LANG_DETECT: &str = "stt.capability.lang_detect";
const PROBE_KEYS: &[&str] = &[
    KEY_ARCH,
    KEY_NAME,
    KEY_VARIANT,
    KEY_LANGUAGES,
    KEY_CAP_STREAMING,
    KEY_CAP_TRANSLATE,
    KEY_CAP_LANG_DETECT,
];

/// Notre degré de confiance que l'app peut faire tourner un modèle donné, jugé sur son
/// seul en-tête GGUF (avant téléchargement).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Compatibility {
    /// Analysé comme GGUF, et l'architecture fait partie de celles que livre transcribe-cpp.
    Compatible,
    /// Analysé comme GGUF, mais l'architecture nous est inconnue : ça pourrait marcher.
    MaybeIncompatible,
    /// Pas un GGUF utilisable (magic invalide, version non prise en charge, malformé).
    Unsupported,
    /// Pas encore examiné.
    #[default]
    Unknown,
}

/// Capacités affichées dans l'interface des modèles. Chaque champ est optionnel exprès :
/// `None` signifie « pas encore connu » : un modèle communautaire dont l'en-tête omet la clé,
/// ou un champ (streaming parakeet) que l'analyse de l'en-tête ne peut pas déterminer.
/// L'interface l'affiche honnêtement comme inconnu, et l'exécution le renseigne pour de vrai
/// une fois le modèle chargé.
#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct CapabilityProbe {
    pub verdict: Compatibility,
    /// `general.name`, s'il est présent.
    pub display_name: Option<String>,
    /// `general.architecture`, s'il est présent.
    pub architecture: Option<String>,
    /// `stt.variant`, s'il est présent.
    pub variant: Option<String>,
    /// `general.languages` : codes des langues transcriptibles.
    pub languages: Option<Vec<String>>,
    /// `stt.capability.streaming` : prise en charge native du streaming en direct.
    pub supports_streaming: Option<bool>,
    /// `stt.capability.translate` : traduction vers l'anglais.
    pub supports_translation: Option<bool>,
    /// `stt.capability.lang_detect` : détection automatique de la langue.
    pub supports_language_detect: Option<bool>,
}

impl CapabilityProbe {
    /// Une sonde pour un fichier qu'on n'a définitivement pas pu lire comme un GGUF utilisable.
    pub fn unsupported() -> Self {
        CapabilityProbe {
            verdict: Compatibility::Unsupported,
            ..Default::default()
        }
    }

    /// Construit une sonde à partir des métadonnées GGUF analysées.
    ///
    /// Pour la famille parakeet, le streaming est *déduit* par le chargeur natif de
    /// transcribe-cpp à partir des hparams de l'encodeur plutôt que d'un simple booléen : quand la
    /// clé explicite `stt.capability.streaming` est absente, on le laisse à `None`
    /// (inconnu) et la réconciliation après chargement tranche. On ne devine jamais.
    pub fn from_metadata(meta: &GgufMetadata) -> Self {
        let architecture = meta.get_str(KEY_ARCH).map(str::to_string);
        let verdict = match architecture.as_deref() {
            Some(arch) if KNOWN_ARCHES.contains(&arch) => Compatibility::Compatible,
            _ => Compatibility::MaybeIncompatible,
        };
        CapabilityProbe {
            verdict,
            display_name: meta.get_str(KEY_NAME).map(str::to_string),
            architecture,
            variant: meta.get_str(KEY_VARIANT).map(str::to_string),
            languages: meta.get_string_array(KEY_LANGUAGES),
            supports_streaming: meta.get_bool(KEY_CAP_STREAMING),
            supports_translation: meta.get_bool(KEY_CAP_TRANSLATE),
            supports_language_detect: meta.get_bool(KEY_CAP_LANG_DETECT),
        }
    }
}

/// Lit les capacités d'un modèle dans l'en-tête d'un GGUF local. Voir la doc du module pour
/// l'histoire de la substitution (`GgufHeaderProber` maintenant, un prober adossé à
/// transcribe-cpp plus tard).
pub trait CapabilityProber: Send + Sync {
    /// Sonde un GGUF déjà sur le disque (examens du dossier perso et du cache HF, après téléchargement).
    fn probe_file(&self, path: &Path) -> CapabilityProbe;
}

/// Prober en Rust pur adossé à [`crate::managers::gguf_meta`]. L'implémentation par défaut
/// et, dans un avenir prévisible, la seule.
pub struct GgufHeaderProber;

impl CapabilityProber for GgufHeaderProber {
    fn probe_file(&self, path: &Path) -> CapabilityProbe {
        match read_header_metadata(path) {
            Ok(meta) => CapabilityProbe::from_metadata(&meta),
            Err(_) => CapabilityProbe::unsupported(),
        }
    }
}

/// Lit juste assez de `path` pour analyser son en-tête de métadonnées GGUF, sans jamais
/// charger les données des tenseurs (parfois plusieurs Go). Agrandit le préfixe
/// géométriquement si un en-tête est exceptionnellement gros.
fn read_header_metadata(path: &Path) -> Result<GgufMetadata, GgufError> {
    // Le bloc de métadonnées KV précède la table d'infos des tenseurs. Les modèles ASR livrés
    // le placent entièrement bien en deçà des 64 premiers Kio : c'est donc la lecture du cas
    // courant. Des GGUF anciens ou communautaires peuvent le porter plus loin : la boucle agrandit
    // le préfixe géométriquement (en sautant directement à la taille dont l'analyseur dit avoir
    // besoin) jusqu'à un plafond strict.
    const INITIAL_PREFIX: usize = 64 << 10; // 64 Kio
    const MAX_PREFIX: usize = 16 << 20; // 16 Mio

    /// Lit jusqu'à `size` octets depuis le début de `path`, en tolérant les lectures courtes.
    fn read_prefix(path: &Path, size: usize) -> std::io::Result<Vec<u8>> {
        use std::io::Read;
        let mut file = std::fs::File::open(path)?;
        let mut buf = vec![0u8; size];
        let mut filled = 0;
        while filled < buf.len() {
            match file.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        buf.truncate(filled);
        Ok(buf)
    }

    let mut size = INITIAL_PREFIX;
    loop {
        let buf = read_prefix(path, size).map_err(|_| GgufError::Malformed("cannot read file"))?;
        let read_len = buf.len();
        match gguf_meta::parse_header(&buf, PROBE_KEYS) {
            Ok(meta) => return Ok(meta),
            Err(GgufError::Truncated { needed }) => {
                if read_len < size {
                    // EOF atteint et toujours tronqué → fichier plus court que son en-tête.
                    return Err(GgufError::Malformed("file shorter than its header"));
                }
                let next = needed.max(size.saturating_mul(2)).min(MAX_PREFIX);
                if next <= size {
                    return Err(GgufError::Truncated { needed });
                }
                size = next;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gguf_meta::{GgufMetadata, GgufValue};
    use super::*;
    use std::collections::HashMap;

    fn meta_with(kvs: Vec<(&str, GgufValue)>) -> GgufMetadata {
        let mut kv = HashMap::new();
        for (k, v) in kvs {
            kv.insert(k.to_string(), v);
        }
        GgufMetadata { kv }
    }

    #[test]
    fn known_arch_is_compatible_and_reads_caps() {
        let meta = meta_with(vec![
            ("general.architecture", GgufValue::String("parakeet".into())),
            (
                "general.name",
                GgufValue::String("Parakeet Unified EN 0.6B".into()),
            ),
            ("stt.capability.streaming", GgufValue::Bool(true)),
            (
                "general.languages",
                GgufValue::Array(vec![GgufValue::String("en".into())]),
            ),
        ]);
        let probe = CapabilityProbe::from_metadata(&meta);
        assert_eq!(probe.verdict, Compatibility::Compatible);
        assert_eq!(
            probe.display_name.as_deref(),
            Some("Parakeet Unified EN 0.6B")
        );
        assert_eq!(probe.architecture.as_deref(), Some("parakeet"));
        assert_eq!(probe.supports_streaming, Some(true));
        assert_eq!(probe.languages, Some(vec!["en".to_string()]));
        // Une clé absente reste inconnue au lieu de valoir false par défaut.
        assert_eq!(probe.supports_translation, None);
    }

    #[test]
    fn unknown_arch_is_maybe_incompatible() {
        let meta = meta_with(vec![(
            "general.architecture",
            GgufValue::String("llama".into()),
        )]);
        assert_eq!(
            CapabilityProbe::from_metadata(&meta).verdict,
            Compatibility::MaybeIncompatible
        );
    }
}
