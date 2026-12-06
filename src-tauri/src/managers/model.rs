use super::model_capabilities::{
    CapabilityProbe, CapabilityProber, Compatibility, GgufHeaderProber,
};
use crate::settings::{get_settings, write_settings};
use anyhow::Result;
use hf_hub::api::tokio::{ApiBuilder, CancellationToken, Progress};
use hf_hub::{Cache, Repo, RepoType};
use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

mod download;
// Voice : téléchargements des LLM locaux.
mod llm;

use download::{
    HttpDownloadOutcome, RateMeter, DOWNLOAD_STALL_TIMEOUT, PROGRESS_THROTTLE, PROGRESS_TICK,
};

/// D'où vient un modèle et comment on l'obtient : le discriminant d'aiguillage
/// pour le téléchargement et la résolution sur le disque.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub enum ModelSource {
    /// Téléchargement HTTP direct depuis une URL. Aucun modèle proposé par
    /// Voice ne l'utilise : tous viennent de Hugging Face.
    Url {
        url: String,
        /// SHA-256 attendu pour la vérification d'intégrité ; `None` la saute.
        sha256: Option<String>,
    },
    /// Un fichier dans un dépôt du Hub Hugging Face, récupéré via hf-hub dans le cache HF
    /// partagé (pour que d'autres outils le réutilisent). Le fichier dans le dépôt est
    /// [`ModelInfo::filename`].
    HuggingFace { repo_id: String, revision: String },
    /// Déjà présent sur le disque : un modèle perso fourni par l'utilisateur, ou un modèle
    /// découvert dans un cache partagé. Rien à télécharger.
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub filename: String,
    pub source: ModelSource,
    pub size_mb: u64,
    pub is_downloaded: bool,
    pub is_downloading: bool,
    pub partial_size: u64,
    pub accuracy_score: f32, // De 0.0 à 1.0, plus c'est haut, plus c'est précis
    pub speed_score: f32,    // De 0.0 à 1.0, plus c'est haut, plus c'est rapide
    pub supports_translation: bool, // Indique si le modèle sait traduire vers l'anglais
    pub is_recommended: bool, // Indique si c'est le modèle recommandé aux nouveaux utilisateurs
    pub supported_languages: Vec<String>, // Langues que ce modèle sait transcrire
    pub supports_language_selection: bool, // Indique si l'utilisateur peut choisir explicitement une langue
    pub is_custom: bool, // Indique s'il s'agit d'un modèle perso fourni par l'utilisateur
    pub supports_streaming: bool, // Indique si ce modèle prend en charge l'aperçu en streaming en direct (transcribe-cpp)
    pub supports_language_detection: bool, // Indique si le modèle sait détecter automatiquement la langue (conditionne l'option "Auto")
}

const CHINESE_LANGUAGE_CODE: &str = "zh";

fn recognition_language(language: &str) -> &str {
    match language {
        "zh-Hans" | "zh-Hant" => CHINESE_LANGUAGE_CODE,
        other => other,
    }
}

/// La sous-étiquette de langue principale d'une étiquette, sans suffixe BCP-47 de
/// région ou d'écriture (`en-US` → `en`, `zh-Hant` → `zh`).
fn base_language(language: &str) -> &str {
    language.split(&['-', '_'][..]).next().unwrap_or(language)
}

/// Le `languageIdentity` du paquet pour un code (`no`→`nb`, `tl`→`fil`, `iw`→`he`,
/// `jw`→`jv`). Pour la comparaison seulement : transmettre le code propre au modèle.
pub(crate) fn canonical_language_code(language: &str) -> &str {
    match base_language(language) {
        "no" => "nb",
        "tl" => "fil",
        "iw" => "he",
        "jw" => "jv",
        base => base,
    }
}

fn canonicalize_supported_languages(languages: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut canonical = Vec::with_capacity(languages.len());

    for language in languages {
        let language = recognition_language(&language).to_string();
        if seen.insert(language.clone()) {
            canonical.push(language);
        }
    }

    canonical
}

/// Une quantification téléchargeable d'un modèle du catalogue.
#[derive(Debug, Clone)]
pub struct QuantFile {
    pub filename: String,
    pub quant: String,
    pub size_bytes: u64,
}

/// Choisit la quantification par défaut parmi `files` : celle dont le `quant` correspond à
/// `default_quant`, sinon le premier fichier. L'unique source de la règle « quel fichier
/// présente-t-on », partagée par [`ModelDescriptor::default_file`] et la construction
/// des ids du catalogue, pour que les deux ne puissent jamais diverger.
pub(crate) fn default_quant_file<'a>(
    files: &'a [QuantFile],
    default_quant: Option<&str>,
) -> Option<&'a QuantFile> {
    files
        .iter()
        .find(|f| Some(f.quant.as_str()) == default_quant)
        .or_else(|| files.first())
}

/// État en direct sur le disque : la moitié de [`ModelInfo`] qui ne fait pas partie de la
/// spec statique. Gardé à part pour qu'un descripteur reste purement descriptif et que
/// l'état puisse être recalculé sans le reconstruire.
#[derive(Debug, Clone, Default)]
pub struct DiskStatus {
    pub is_downloaded: bool,
    pub is_downloading: bool,
    pub partial_size: u64,
}

/// La spec d'un modèle du catalogue embarqué : tout `catalog.json` normalisé
/// en une seule forme, rendu en [`ModelInfo`] destiné au front via
/// [`ModelDescriptor::to_model_info`] en le combinant avec un [`DiskStatus`].
/// (Le catalogue est la seule source qui passe par là ; l'ancienne table
/// et les examens du disque construisent `ModelInfo` directement.)
#[derive(Debug, Clone)]
pub struct ModelDescriptor {
    pub id: String,
    pub source: ModelSource,
    pub name: String,
    pub description: String,
    pub caps: CapabilityProbe,
    pub files: Vec<QuantFile>,
    pub default_quant: Option<String>,
    pub speed_score: f32,
    pub accuracy_score: f32,
    /// Priorité de tri éditoriale sur tout le catalogue (plus petit = plus haut). Pilote
    /// l'ordre de la liste ; indépendante de `recommended`.
    pub recommended_rank: Option<u32>,
    /// Indique si le modèle fait partie de la petite sélection montrée aux nouveaux utilisateurs
    /// pendant l'accueil (avec le badge « Recommandé »). Un modèle peut avoir un rang pour l'ordre
    /// sans faire partie de cette sélection.
    pub recommended: bool,
}

impl ModelDescriptor {
    /// La quantification présentée pour le téléchargement et la taille : celle déclarée par défaut,
    /// sinon le premier fichier.
    pub(crate) fn default_file(&self) -> Option<&QuantFile> {
        default_quant_file(&self.files, self.default_quant.as_deref())
    }

    /// Rend le [`ModelInfo`] destiné au front en combinant cette spec avec l'état
    /// `status` en direct du disque.
    pub fn to_model_info(&self, status: &DiskStatus) -> ModelInfo {
        self.render_model_info(self.default_file(), status)
    }

    /// [`ModelInfo`] pour une quantification précise `file` de ce modèle du catalogue : c'est ainsi
    /// que les fichiers d'autres quantifications trouvés sur le disque apparaissent avec toutes les
    /// métadonnées du catalogue au lieu de modèles perso anonymes. La quantification par défaut garde
    /// le nom simple du catalogue ; toute autre l'ajoute ("Name (Q4_K_M)") pour que deux
    /// quantifications d'un même modèle restent distinguables, et seule celle par défaut porte
    /// le badge Recommandé. L'identité reste `"{repo_id}/{filename}"` : la
    /// quantification par défaut s'affiche donc exactement comme l'entrée initiale.
    pub fn to_model_info_for_file(&self, file: &QuantFile, status: &DiskStatus) -> ModelInfo {
        self.render_model_info(Some(file), status)
    }

    fn render_model_info(&self, file: Option<&QuantFile>, status: &DiskStatus) -> ModelInfo {
        let is_default = match (file, self.default_file()) {
            (Some(f), Some(d)) => f.filename == d.filename,
            _ => true,
        };
        let id = match (&self.source, file) {
            (ModelSource::HuggingFace { repo_id, .. }, Some(f)) => {
                format!("{}/{}", repo_id, f.filename)
            }
            _ => self.id.clone(),
        };
        let name = if is_default {
            self.name.clone()
        } else {
            format!(
                "{} ({})",
                self.name,
                file.map(|f| f.quant.as_str()).unwrap_or("")
            )
        };
        let languages =
            canonicalize_supported_languages(self.caps.languages.clone().unwrap_or_default());
        ModelInfo {
            id,
            name,
            description: self.description.clone(),
            filename: file.map(|f| f.filename.clone()).unwrap_or_default(),
            source: self.source.clone(),
            size_mb: file.map(|f| f.size_bytes / (1024 * 1024)).unwrap_or(0),
            is_downloaded: status.is_downloaded,
            is_downloading: status.is_downloading,
            partial_size: status.partial_size,
            accuracy_score: self.accuracy_score,
            speed_score: self.speed_score,
            supports_translation: self.caps.supports_translation.unwrap_or(false),
            is_recommended: self.recommended && is_default,
            supports_language_selection: languages.len() > 1,
            supported_languages: languages,
            // Les modèles du catalogue sont toujours des téléchargements depuis HF, jamais des fichiers
            // perso déposés par l'utilisateur (ceux-là contournent le descripteur et règlent ceci directement).
            is_custom: false,
            supports_streaming: self.caps.supports_streaming.unwrap_or(false),
            supports_language_detection: self.caps.supports_language_detect.unwrap_or(false),
        }
    }
}

/// Résout l'*intention* de langue enregistrée par l'utilisateur (`"auto"` ou un code de langue)
/// en langue qu'un modèle donné utilisera réellement.
///
/// La conversion canonique utilisée sur chaque chemin de transcription : calculée au
/// moment de l'usage et **jamais réécrite** dans les réglages, pour que la dernière
/// intention explicite de l'utilisateur survive à un passage par un modèle incompatible et retour.
///
/// La comparaison tient compte de la base ([`base_language`]) et renvoie le code
/// *concret* propre au modèle : une intention nue (`en`) se résout donc en la chaîne exacte
/// qu'attend la table de prompts du moteur (`en-US`) pour les modèles qui annoncent des
/// locales BCP-47 complètes.
///
/// `preferred_languages` (`spoken_languages`) ne compte que quand le modèle ne sait pas
/// détecter et que l'intention n'est pas utilisable : une langue parlée unique l'emporte sur l'anglais.
pub fn effective_language(
    intent: &str,
    preferred_languages: &[String],
    supported_languages: &[String],
    supports_language_detection: bool,
) -> String {
    if supported_languages.is_empty() {
        return intent.to_string();
    }

    if intent != "auto" {
        if let Some(code) = supported_code(intent, supported_languages) {
            return code.clone();
        }
    }

    if supports_language_detection {
        return "auto".to_string();
    }

    // Le modèle ne sait pas détecter et l'intention n'est pas utilisable : repli sur une
    // langue concrète pour ne jamais passer "auto" au moteur. La seule langue que
    // l'utilisateur parle, si le modèle l'entend ; sinon l'anglais ; sinon la première du modèle.
    if let [only] = preferred_languages {
        if let Some(code) = supported_code(only, supported_languages) {
            return code.clone();
        }
    }
    if let Some(en) = supported_languages
        .iter()
        .find(|language| base_language(language) == "en")
    {
        return en.clone();
    }
    recognition_language(&supported_languages[0]).to_string()
}

/// Le code propre au modèle pour `language`, s'il l'entend.
pub(crate) fn supported_code<'a>(
    language: &str,
    supported_languages: &'a [String],
) -> Option<&'a String> {
    // D'abord la base exacte, puis les alias : avec `no` et `nb` listés tous deux, `nb` doit choisir `nb`.
    supported_languages
        .iter()
        .find(|code| base_language(code) == base_language(language))
        .or_else(|| {
            supported_languages
                .iter()
                .find(|code| canonical_language_code(code) == canonical_language_code(language))
        })
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DownloadProgress {
    pub model_id: String,
    pub downloaded: u64,
    pub total: u64,
    pub percentage: f64,
    /// Mesuré sur une fenêtre glissante de ce seul transfert (octets repris
    /// depuis le disque exclus) ; `None` tant qu'il n'y a pas assez pour mesurer.
    pub bytes_per_sec: Option<f64>,
}

/// Renvoie le cache HF actif, suivi du cache d'avant la v0.9.6 pour les mises à jour
/// portables. Les téléchargements utilisent toujours `Cache::from_env()` et n'écrivent donc
/// que dans le cache portable actif.
fn hf_caches() -> Vec<Cache> {
    let current = Cache::from_env();
    let mut caches = vec![current.clone()];

    if crate::portable::is_portable() {
        let legacy = crate::portable::previous_hf_home()
            .map(|home| Cache::new(home.join("hub")))
            .unwrap_or_default();
        if legacy.path() != current.path() {
            caches.push(legacy);
        }
    }

    caches
}

fn hf_cached_path(repo_id: &str, revision: &str, filename: &str) -> Option<PathBuf> {
    hf_cached_path_in(&hf_caches(), repo_id, revision, filename)
}

/// Réutilise un fichier existant quelle que soit la révision qui l'a téléchargé à l'origine.
/// Préfère le commit épinglé demandé, puis main, puis les autres instantanés.
fn hf_cached_path_in(
    caches: &[Cache],
    repo_id: &str,
    revision: &str,
    filename: &str,
) -> Option<PathBuf> {
    hf_cached_paths_in(caches, repo_id, revision, filename)
        .into_iter()
        .find(|path| path.is_file())
}

/// Dossiers d'instantanés dans l'ordre de recherche, le cache actif l'emportant en cas d'égalité.
/// Partagé par la recherche, la découverte et la suppression ; aucun historique des révisions du catalogue n'est nécessaire.
fn hf_snapshot_paths(caches: &[Cache], repo_id: &str, revision: &str) -> Vec<PathBuf> {
    let mut snapshots = Vec::new();
    for (cache_index, cache) in caches.iter().enumerate() {
        let repo_dir = cache
            .path()
            .join(Repo::new(repo_id.to_string(), RepoType::Model).folder_name());
        let root = repo_dir.join("snapshots");
        let refs = repo_dir.join("refs");
        let read_ref = |name: &str| {
            fs::read_to_string(refs.join(name))
                .ok()
                .map(|s| s.trim().to_string())
        };
        let pin = read_ref(revision).unwrap_or_else(|| revision.to_string());
        let main = read_ref("main");
        // Les refs connues fonctionnent encore quand la liste du dossier est indisponible.
        let mut paths = vec![root.join(&pin), root.join(revision)];
        if let Some(main) = &main {
            paths.push(root.join(main));
        }
        match fs::read_dir(&root) {
            Ok(entries) => paths.extend(entries.flatten().map(|e| e.path())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => warn!("Couldn't list HF snapshots at {:?}: {}", root, e),
        }
        for path in paths.into_iter().filter(|path| path.is_dir()) {
            let Some(commit) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let rank = if commit == revision || commit == pin {
                0
            } else if main.as_deref() == Some(commit) {
                1
            } else {
                2
            };
            snapshots.push((rank, cache_index, path));
        }
    }
    snapshots.sort();
    snapshots.dedup();
    snapshots.into_iter().map(|(_, _, path)| path).collect()
}

/// Inclut les pointeurs orphelins, pour que la suppression d'un modèle nettoie toutes ses copies.
fn hf_cached_paths_in(
    caches: &[Cache],
    repo_id: &str,
    revision: &str,
    filename: &str,
) -> Vec<PathBuf> {
    hf_snapshot_paths(caches, repo_id, revision)
        .into_iter()
        .map(|snapshot| snapshot.join(filename))
        .filter(|path| path.is_file() || path.is_symlink())
        .collect()
}

/// Le dossier `models--org--name` où se trouve un fichier en cache.
fn hf_repo_dir(cached_file: &Path) -> Option<PathBuf> {
    cached_file
        .ancestors()
        .find(|dir| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("models--"))
        })
        .map(Path::to_path_buf)
}

/// Le blob que possède un pointeur d'instantané, s'il peut être supprimé avec lui :
/// `None` pour les fichiers ordinaires (sous Windows, le repli de hf-hub sans lien symbolique renomme
/// le blob dans l'instantané), les pointeurs orphelins (des copies à d'autres commits peuvent partager
/// un blob déjà disparu), les cibles hors du `blobs/` du dépôt, et les blobs
/// qu'un autre nom de fichier référence encore.
fn unshared_blob(pointer: &Path, deleting: &HashSet<PathBuf>) -> std::io::Result<Option<PathBuf>> {
    let is_symlink = fs::symlink_metadata(pointer)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    let Some(repo_dir) = hf_repo_dir(pointer).filter(|_| is_symlink) else {
        return Ok(None);
    };
    let blob = match fs::canonicalize(pointer) {
        Ok(blob) => blob,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    // Ne supprime que de vrais blobs HF, pas des cibles de liens symboliques quelconques.
    let blobs = fs::canonicalize(repo_dir.join("blobs"))?;
    if blob.parent() != Some(blobs.as_path())
        || blob_is_shared(&repo_dir.join("snapshots"), &blob, deleting)?
    {
        return Ok(None);
    }
    Ok(Some(blob))
}

/// Préserve les blobs référencés par un autre nom de fichier, y compris dans des sous-dossiers.
/// Les erreurs de listage sont renvoyées au lieu de supposer qu'un blob n'est pas partagé.
fn blob_is_shared(dir: &Path, blob: &Path, deleting: &HashSet<PathBuf>) -> std::io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if deleting.contains(&path) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if blob_is_shared(&path, blob, deleting)? {
                return Ok(true);
            }
        } else if kind.is_symlink() {
            match fs::canonicalize(&path) {
                Ok(target) if target == blob => return Ok(true),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(false)
}

/// `fs::remove_file`, où un fichier déjà disparu compte comme rien de
/// supprimé plutôt que comme une erreur : la suppression reste ainsi idempotente.
fn remove_file_if_present(path: &Path) -> std::io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        // Nomme le fichier : une suppression peut s'arrêter en cours de route parmi plusieurs copies.
        Err(e) => Err(std::io::Error::new(
            e.kind(),
            format!("Impossible de supprimer {} : {}", path.display(), e),
        )),
    }
}

/// Nom convivial annoncé par les métadonnées GGUF, s'il est présent. Les chaînes vides ne
/// sont pas des noms d'affichage utiles : les appelants peuvent garder leur repli sur le nom de fichier ou le dépôt.
fn probed_display_name(probe: &CapabilityProbe) -> Option<String> {
    probe
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Champs de capacité d'un modèle découvert localement sur le disque, dérivés de la sonde
/// de son en-tête GGUF. Tout ce qui n'a pas de métadonnées GGUF lisibles (un ancien fichier
/// `.bin`, ou un en-tête qui omet simplement une clé) se ramène à « aucune
/// capacité annoncée » ; transcribe-cpp réconcilie quand même les vraies valeurs au chargement.
/// Partagé par les deux chemins de découverte locale (dossier des modèles perso + cache HF) pour
/// qu'ils présentent les capacités de façon identique.
struct LocalCaps {
    supports_streaming: bool,
    supports_translation: bool,
    supports_language_selection: bool,
    supports_language_detection: bool,
    supported_languages: Vec<String>,
}

fn local_caps(probe: &CapabilityProbe) -> LocalCaps {
    let languages = canonicalize_supported_languages(probe.languages.clone().unwrap_or_default());
    LocalCaps {
        supports_streaming: probe.supports_streaming.unwrap_or(false),
        supports_translation: probe.supports_translation.unwrap_or(false),
        // On ne propose un sélecteur de langue que s'il y a plus d'une langue à choisir.
        supports_language_selection: languages.len() > 1,
        supports_language_detection: probe.supports_language_detect.unwrap_or(false),
        supported_languages: languages,
    }
}

/// Id de téléchargement sous lequel un téléchargement autonome du détecteur de langue signale
/// sa progression, sa fin et son annulation, comme celui d'un modèle.
pub const LANGUAGE_DETECTOR_ID: &str = "language-detector";

/// Où la progression du téléchargement d'un fichier est signalée : sous `model_id`, ses octets
/// comptés à partir de `offset`, sur `total` (par défaut : `offset` + la taille propre du
/// fichier). Permet à deux fichiers (le détecteur de langue, puis un modèle) de remplir une seule barre.
#[derive(Clone)]
pub(super) struct ProgressTarget {
    pub model_id: String,
    pub offset: u64,
    pub total: Option<u64>,
}

impl ProgressTarget {
    /// Un fichier qui rend compte seul.
    fn own(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            offset: 0,
            total: None,
        }
    }

    /// L'événement pour `downloaded` octets sur le `total` de ce fichier.
    pub(super) fn progress(
        &self,
        downloaded: u64,
        total: u64,
        bytes_per_sec: Option<f64>,
    ) -> DownloadProgress {
        let downloaded = self.offset + downloaded;
        let total = self.total.unwrap_or(self.offset + total).max(downloaded);
        DownloadProgress {
            model_id: self.model_id.clone(),
            downloaded,
            total,
            percentage: if total > 0 {
                downloaded as f64 / total as f64 * 100.0
            } else {
                0.0
            },
            bytes_per_sec,
        }
    }
}

/// Un fichier à récupérer depuis Hugging Face.
struct FileTransfer<'a> {
    /// Le nom qu'on lui donne dans les logs.
    label: &'a str,
    repo_id: &'a str,
    revision: &'a str,
    filename: &'a str,
    progress: ProgressTarget,
}

/// Relie la progression asynchrone des téléchargements hf-hub à l'événement
/// `model-download-progress`. hf-hub clone le reporter : l'état partagé vit donc derrière un `Arc`.
#[derive(Clone)]
struct HfDownloadProgress {
    app_handle: AppHandle,
    target: ProgressTarget,
    state: Arc<Mutex<HfProgressState>>,
}

/// `(downloaded, total, bytes_per_sec)` à émettre.
type HfProgressSnapshot = (u64, u64, Option<f64>);

struct HfProgressState {
    total: u64,
    downloaded: u64,
    /// `None` tant que hf-hub n'a pas signalé le décalage de reprise ; voir [`Self::on_update`].
    rate: Option<RateMeter>,
    last_emit: Instant,
    /// Chaque callback (même ceux écartés par la limitation) l'incrémente ; le chien de garde
    /// anti-blocage le lit. Démarre à la construction, pour qu'un blocage avant le premier octet,
    /// par exemple une requête de métadonnées ou de résolution coincée, compte aussi comme un blocage.
    last_activity: Instant,
}

impl HfProgressState {
    fn new(now: Instant) -> Self {
        Self {
            total: 0,
            downloaded: 0,
            rate: None,
            last_emit: now,
            last_activity: now,
        }
    }

    fn on_init(&mut self, size: u64, now: Instant) {
        self.total = size;
        self.downloaded = 0;
        self.rate = None;
        self.last_activity = now;
    }

    fn on_update(&mut self, size: u64, now: Instant) -> Option<HfProgressSnapshot> {
        self.last_activity = now;
        let Some(rate) = self.rate.as_mut() else {
            // Le premier `update(start)` de hf-hub après `init` est le décalage de reprise déjà
            // sur le disque, pas du transfert : on s'en sert comme base du débit et on l'émet aussitôt
            // pour que la barre n'affiche pas 0 % un instant.
            self.downloaded = size;
            self.rate = Some(RateMeter::new(size));
            self.last_emit = now;
            return Some((self.downloaded, self.total, None));
        };
        self.downloaded = self.downloaded.saturating_add(size);
        // Limite le rythme, mais émet toujours le dernier octet.
        let done = self.total > 0 && self.downloaded >= self.total;
        if !done && now.duration_since(self.last_emit) < PROGRESS_THROTTLE {
            return None;
        }
        self.last_emit = now;
        Some((
            self.downloaded,
            self.total,
            rate.sample(self.downloaded, now),
        ))
    }

    /// Réémet pendant une accalmie pour que le débit décroisse au lieu de se figer.
    fn on_tick(&mut self, now: Instant) -> Option<HfProgressSnapshot> {
        let rate = self.rate.as_mut()?;
        if now.duration_since(self.last_emit) < PROGRESS_TICK {
            return None;
        }
        self.last_emit = now;
        Some((
            self.downloaded,
            self.total,
            rate.sample(self.downloaded, now),
        ))
    }
}

impl HfDownloadProgress {
    fn new(app_handle: AppHandle, target: ProgressTarget) -> Self {
        Self {
            app_handle,
            target,
            state: Arc::new(Mutex::new(HfProgressState::new(Instant::now()))),
        }
    }

    /// Instant du plus récent signe de vie du transfert.
    fn last_activity(&self) -> Instant {
        self.state.lock().unwrap().last_activity
    }

    /// Appelé périodiquement par le chien de garde anti-blocage.
    fn tick(&self) {
        let snapshot = self.state.lock().unwrap().on_tick(Instant::now());
        if let Some(snapshot) = snapshot {
            self.emit(snapshot);
        }
    }

    fn emit(&self, (downloaded, total, bytes_per_sec): HfProgressSnapshot) {
        let _ = self.app_handle.emit(
            "model-download-progress",
            &self.target.progress(downloaded, total, bytes_per_sec),
        );
    }
}

impl Progress for HfDownloadProgress {
    async fn init(&mut self, size: usize, _filename: &str) {
        // Pas d'émission : le décalage de reprise suit immédiatement (voir `on_update`).
        self.state
            .lock()
            .unwrap()
            .on_init(size as u64, Instant::now());
    }

    async fn update(&mut self, size: usize) {
        let snapshot = self
            .state
            .lock()
            .unwrap()
            .on_update(size as u64, Instant::now());
        if let Some(snapshot) = snapshot {
            self.emit(snapshot);
        }
    }

    async fn finish(&mut self) {
        let total = {
            let st = self.state.lock().unwrap();
            st.total.max(st.downloaded)
        };
        self.emit((total, total, None));
    }
}

/// Garde RAII qui efface le drapeau à vol unique `is_rescanning` au drop, pour que le
/// créneau soit libéré sur chaque chemin de sortie (retours anticipés et `?` compris).
struct RescanGuard {
    flag: Arc<AtomicBool>,
}

impl Drop for RescanGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

/// Garde RAII qui nettoie l'état de téléchargement (drapeau `is_downloading` et drapeau d'annulation)
/// au drop, sauf s'il a été explicitement désarmé. Garantit un nettoyage cohérent sur
/// chaque chemin d'erreur sans nettoyage manuel à chaque `?` ou `return Err`.
struct DownloadCleanup<'a> {
    available_models: &'a Mutex<HashMap<String, ModelInfo>>,
    cancel_flags: &'a Arc<Mutex<HashMap<String, CancellationToken>>>,
    model_id: String,
    disarmed: bool,
}

impl<'a> Drop for DownloadCleanup<'a> {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        {
            let mut models = self.available_models.lock().unwrap();
            if let Some(model) = models.get_mut(self.model_id.as_str()) {
                model.is_downloading = false;
            }
        }
        self.cancel_flags.lock().unwrap().remove(&self.model_id);
    }
}

/// Un modèle ONNX retiré : plus rien ne sait le charger, mais il peut encore se trouver sur
/// le disque. L'écran de mise à jour propose son remplaçant GGUF puis le supprime.
/// Cette table est l'unique source de vérité sur les modèles retirés ; le front
/// ne fait qu'afficher ce que renvoie `get_retired_models`.
struct RetiredOnnxModel {
    id: &'static str,
    name: &'static str,
    /// Tous les noms sous lesquels le modèle a été stocké dans le dossier des modèles : un dossier,
    /// ou pour GigaAM avant #1088, un unique fichier `.onnx`.
    disk_names: &'static [&'static str],
    size_mb: u64,
    /// Dépôt Hugging Face du modèle du catalogue qui le remplace.
    replacement_repo: &'static str,
}

const RETIRED_ONNX_MODELS: &[RetiredOnnxModel] = &[
    RetiredOnnxModel {
        id: "parakeet-tdt-0.6b-v2",
        name: "Parakeet V2",
        disk_names: &["parakeet-tdt-0.6b-v2-int8"],
        size_mb: 451,
        replacement_repo: "handy-computer/parakeet-tdt-0.6b-v2-gguf",
    },
    RetiredOnnxModel {
        id: "parakeet-tdt-0.6b-v3",
        name: "Parakeet V3",
        disk_names: &["parakeet-tdt-0.6b-v3-int8"],
        size_mb: 456,
        replacement_repo: "handy-computer/parakeet-tdt-0.6b-v3-gguf",
    },
    RetiredOnnxModel {
        id: "moonshine-base",
        name: "Moonshine Base",
        disk_names: &["moonshine-base"],
        size_mb: 55,
        replacement_repo: "handy-computer/moonshine-base-gguf",
    },
    RetiredOnnxModel {
        id: "moonshine-tiny-streaming-en",
        name: "Moonshine V2 Tiny",
        disk_names: &["moonshine-tiny-streaming-en"],
        size_mb: 31,
        replacement_repo: "handy-computer/moonshine-streaming-tiny-gguf",
    },
    RetiredOnnxModel {
        id: "moonshine-small-streaming-en",
        name: "Moonshine V2 Small",
        disk_names: &["moonshine-small-streaming-en"],
        size_mb: 99,
        replacement_repo: "handy-computer/moonshine-streaming-small-gguf",
    },
    RetiredOnnxModel {
        id: "moonshine-medium-streaming-en",
        name: "Moonshine V2 Medium",
        disk_names: &["moonshine-medium-streaming-en"],
        size_mb: 192,
        replacement_repo: "handy-computer/moonshine-streaming-medium-gguf",
    },
    RetiredOnnxModel {
        id: "sense-voice-int8",
        name: "SenseVoice",
        disk_names: &["sense-voice-int8"],
        size_mb: 152,
        replacement_repo: "handy-computer/SenseVoiceSmall-gguf",
    },
    RetiredOnnxModel {
        id: "gigaam-v3-e2e-ctc",
        name: "GigaAM v3",
        disk_names: &["giga-am-v3-int8", "giga-am-v3.int8.onnx"],
        size_mb: 151,
        replacement_repo: "handy-computer/gigaam-v3-e2e-ctc-gguf",
    },
    RetiredOnnxModel {
        id: "canary-180m-flash",
        name: "Canary 180M Flash",
        disk_names: &["canary-180m-flash"],
        size_mb: 146,
        replacement_repo: "handy-computer/canary-180m-flash-gguf",
    },
    RetiredOnnxModel {
        id: "canary-1b-v2",
        name: "Canary 1B v2",
        disk_names: &["canary-1b-v2"],
        size_mb: 691,
        replacement_repo: "handy-computer/canary-1b-v2-gguf",
    },
    RetiredOnnxModel {
        id: "cohere-int8",
        name: "Cohere",
        disk_names: &["cohere-int8"],
        size_mb: 1708,
        replacement_repo: "handy-computer/cohere-transcribe-03-2026-gguf",
    },
];

/// Un modèle ONNX retiré trouvé sur le disque.
#[derive(Serialize, Clone, Debug, Type)]
pub struct RetiredModel {
    pub id: String,
    pub name: String,
    pub size_mb: u64,
    pub replacement_repo: String,
}

pub struct ModelManager {
    app_handle: AppHandle,
    models_dir: PathBuf,
    available_models: Mutex<HashMap<String, ModelInfo>>,
    cancel_flags: Arc<Mutex<HashMap<String, CancellationToken>>>,
    /// Garde à vol unique pour [`Self::rescan_local_models`], pour que les demandes de
    /// rafraîchissement concurrentes se regroupent au lieu d'examiner le disque en parallèle.
    is_rescanning: Arc<AtomicBool>,
    /// Un seul transfert du détecteur de langue à la fois, quel que soit le nombre de
    /// téléchargements qui en ont besoin.
    detector_download: tokio::sync::Mutex<()>,
}

impl ModelManager {
    pub fn new(app_handle: &AppHandle) -> Result<Self> {
        // Crée le dossier des modèles dans les données de l'app
        let models_dir = crate::portable::app_data_dir(app_handle)
            .map_err(|e| anyhow::anyhow!("Failed to get app data dir: {}", e))?
            .join("models");

        if !models_dir.exists() {
            fs::create_dir_all(&models_dir)?;
        }

        let mut available_models = HashMap::new();

        // Charge le catalogue hors ligne embarqué avant les examens du disque, pour qu'un modèle
        // déjà présent dans le cache HF se fonde dans son entrée de catalogue plus riche (les examens
        // n'insèrent que les ids absents) au lieu d'apparaître comme une simple trouvaille du cache.
        // Ajout seul : voir `seed_catalog_models`.
        Self::seed_catalog_models(&mut available_models);

        // Découvre automatiquement les modèles transcribe-cpp perso (.bin / .gguf) dans le dossier des modèles
        if let Err(e) = Self::discover_custom_transcribe_models(&models_dir, &mut available_models)
        {
            warn!("Failed to discover custom models: {}", e);
        }

        // Découvre automatiquement les modèles GGUF transcribe-cpp déjà présents dans le cache HF partagé.
        Self::discover_hf_cache_models(&mut available_models);

        // Voice : seulement Cohere Transcribe, Canary 1B v2 et Parakeet TDT
        // 0.6B v3 (toute quantification). Écarte les modèles personnalisés.
        available_models.retain(|id, _| crate::voice::catalog::is_offered_registry_id(id));

        let manager = Self {
            app_handle: app_handle.clone(),
            models_dir,
            available_models: Mutex::new(available_models),
            cancel_flags: Arc::new(Mutex::new(HashMap::new())),
            is_rescanning: Arc::new(AtomicBool::new(false)),
            detector_download: tokio::sync::Mutex::new(()),
        };

        // Migre les éventuels modèles embarqués vers le dossier de l'utilisateur
        manager.migrate_bundled_models()?;

        // Vérifie quels modèles sont déjà téléchargés
        manager.update_download_status()?;

        // Sélectionne automatiquement un modèle si aucun ne l'est
        manager.auto_select_model_if_needed()?;

        Ok(manager)
    }

    pub fn get_available_models(&self) -> Vec<ModelInfo> {
        let mut list: Vec<ModelInfo> = {
            let models = self.available_models.lock().unwrap();
            models.values().cloned().collect()
        };
        // Ordre stable et raisonnable : d'abord le rang éditorial du catalogue (plus petit = plus
        // prioritaire), puis tout autre modèle recommandé, puis par précision, vitesse
        // et nom. `ModelInfo` ne porte pas le rang : on le résout donc ici par id à partir du
        // catalogue.
        list.sort_by(|a, b| {
            crate::catalog::rank_of(&a.id)
                .cmp(&crate::catalog::rank_of(&b.id))
                .then((!a.is_recommended).cmp(&(!b.is_recommended)))
                .then(b.accuracy_score.total_cmp(&a.accuracy_score))
                .then(b.speed_score.total_cmp(&a.speed_score))
                .then_with(|| a.name.cmp(&b.name))
        });
        list
    }

    /// Charge dans le registre chaque fichier par défaut du catalogue embarqué (ajout seul).
    /// Les autres quantifications sont plutôt découvertes sur le disque.
    ///
    /// Les entrées du catalogue (`.gguf`, `HuggingFace`) et les anciennes (`.bin`/ONNX, `Url`)
    /// restent SÉPARÉES : fichiers, ids et moteurs différents. Rien n'est fusionné ni
    /// retiré ; l'interface masque simplement les entrées `Url` absentes du disque pour abandonner les
    /// anciens téléchargements, tandis que celles déjà téléchargées restent utilisables. S'exécute avant
    /// les examens du disque pour qu'un modèle en cache se fonde dans son entrée de catalogue.
    fn seed_catalog_models(available_models: &mut HashMap<String, ModelInfo>) {
        use std::collections::hash_map::Entry;
        let mut added = 0usize;
        for desc in crate::catalog::CATALOG.iter() {
            if let Entry::Vacant(slot) = available_models.entry(desc.id.clone()) {
                slot.insert(desc.to_model_info(&DiskStatus::default()));
                added += 1;
            }
        }
        info!("Seeded {} catalog model(s) into the registry", added);
    }

    /// Réserve l'unique créneau de réexamen. Renvoie un garde qui le libère au drop,
    /// ou `None` si un réexamen tourne déjà (les appelants doivent simplement passer leur tour).
    fn try_start_rescan(&self) -> Option<RescanGuard> {
        if self.is_rescanning.swap(true, Ordering::SeqCst) {
            None
        } else {
            Some(RescanGuard {
                flag: self.is_rescanning.clone(),
            })
        }
    }

    /// Relance les examens de découverte locale (dossier des modèles perso + cache HF partagé) pour que
    /// les modèles déposés ou téléchargés hors de l'app apparaissent sans redémarrage.
    /// La fusion est additive : seuls les nouveaux ids sont insérés, si bien que les entrées existantes gardent
    /// leurs valeurs, y compris les capacités sondées à l'exécution par
    /// [`Self::set_runtime_capabilities`]. Lance ensuite [`Self::update_download_status`],
    /// qui recalcule les drapeaux dérivés du disque pour *chaque* entrée ; un réexamen en course avec un
    /// téléchargement en vol peut effacer brièvement son `is_downloading`, mais le téléchargement
    /// continue et l'interface pilotée par événements se corrige d'elle-même.
    ///
    /// Le parcours du disque et les sondes d'en-tête de 64 Kio tournent sur un instantané cloné,
    /// *hors verrou*, pour que les lecteurs ne bloquent jamais sur les E/S ; seule la brève fusion prend le
    /// verrou du registre. Les appels concurrents se regroupent via [`Self::try_start_rescan`].
    pub fn rescan_local_models(&self) -> Result<()> {
        let _guard = match self.try_start_rescan() {
            Some(g) => g,
            None => {
                debug!("Model rescan already in progress; skipping");
                return Ok(());
            }
        };

        // Prend un instantané du registre actuel et découvre sur la copie, hors verrou.
        // Les utilitaires discover_* sont purement additifs (ils sautent les ids déjà présents dans
        // la map) : l'instantané devient donc {actuel} ∪ {nouvellement trouvés}.
        let mut snapshot = self.available_models.lock().unwrap().clone();
        if let Err(e) = Self::discover_custom_transcribe_models(&self.models_dir, &mut snapshot) {
            warn!("Rescan: failed to discover custom models: {}", e);
        }
        Self::discover_hf_cache_models(&mut snapshot);
        // Voice : même filtre qu'au démarrage.
        snapshot.retain(|id, _| crate::voice::catalog::is_offered_registry_id(id));

        // Ne fusionne dans le registre vivant que les ids réellement nouveaux. `or_insert`
        // laisse chaque entrée existante exactement telle qu'elle était.
        let mut added = 0usize;
        {
            let mut live = self.available_models.lock().unwrap();
            for (id, info) in snapshot {
                if let std::collections::hash_map::Entry::Vacant(entry) = live.entry(id) {
                    entry.insert(info);
                    added += 1;
                }
            }
        }

        self.update_download_status()?;
        self.auto_select_model_if_needed()?;
        if added > 0 {
            info!("Model rescan discovered {} new model(s)", added);
        }
        let _ = self.app_handle.emit("models-updated", ());
        Ok(())
    }

    pub fn get_model_info(&self, model_id: &str) -> Option<ModelInfo> {
        let models = self.available_models.lock().unwrap();
        models.get(model_id).cloned()
    }

    /// Réconcilie les capacités annoncées d'un modèle avec la vérité de terrain du
    /// modèle chargé (capacités de transcribe-cpp dérivées du GGUF), en écrasant la
    /// vue d'avant téléchargement (métadonnées du catalogue ou sonde d'en-tête : voir
    /// [`super::model_capabilities`]).
    ///
    /// Corrige les lacunes de la sonde d'en-tête. C'est surtout important pour le **streaming**
    /// (transcribe-cpp le déduit au chargement pour les familles parakeet et streaming, où
    /// la clé GGUF simple peut manquer, et il conditionne la tentative même de streaming :
    /// voir `actions.rs`) et pour la **détection de langue** et l'**ensemble des langues
    /// prises en charge**, qui alimentent [`effective_language`] ; un en-tête mal étiqueté ramènerait sinon
    /// pour de bon une intention "auto" à une langue forcée.
    /// La traduction est aussi réconciliée pour la justesse des badges, même si les chemins d'exécution la
    /// relisent en direct de toute façon.
    pub fn set_runtime_capabilities(
        &self,
        model_id: &str,
        supports_streaming: bool,
        supports_translation: bool,
        supports_language_detection: bool,
        supported_languages: Vec<String>,
    ) {
        let supported_languages = canonicalize_supported_languages(supported_languages);
        let mut models = self.available_models.lock().unwrap();
        if let Some(model) = models.get_mut(model_id) {
            model.supports_streaming = supports_streaming;
            model.supports_translation = supports_translation;
            model.supports_language_detection = supports_language_detection;
            // Un ensemble vide signifie que le modèle est indépendant de la langue, mais c'est aussi
            // ce que laisse une lecture de capacités ratée : on garde donc la liste sondée ou
            // du catalogue au lieu de vider une liste connue.
            if !supported_languages.is_empty() {
                model.supports_language_selection = supported_languages.len() > 1;
                model.supported_languages = supported_languages;
            }
        }
    }

    fn migrate_bundled_models(&self) -> Result<()> {
        // Cherche les modèles embarqués et les copie dans le dossier de l'utilisateur
        let bundled_models = ["ggml-small.bin"]; // Ajouter ici les autres modèles embarqués, s'il y en a

        for filename in &bundled_models {
            let bundled_path = self.app_handle.path().resolve(
                format!("resources/models/{}", filename),
                tauri::path::BaseDirectory::Resource,
            );

            if let Ok(bundled_path) = bundled_path {
                if bundled_path.exists() {
                    let user_path = self.models_dir.join(filename);

                    // Ne copie que si l'utilisateur n'a pas déjà le modèle
                    if !user_path.exists() {
                        info!("Migrating bundled model {} to user directory", filename);
                        fs::copy(&bundled_path, &user_path)?;
                        info!("Successfully migrated {}", filename);
                    }
                }
            }
        }

        Ok(())
    }

    fn is_retired_on_disk(&self, model: &RetiredOnnxModel) -> bool {
        model
            .disk_names
            .iter()
            .any(|name| self.models_dir.join(name).exists())
    }

    /// Modèles ONNX retirés encore présents sur le disque, quelle que soit la disposition de leur stockage.
    pub fn get_retired_models(&self) -> Vec<RetiredModel> {
        RETIRED_ONNX_MODELS
            .iter()
            .filter(|model| self.is_retired_on_disk(model))
            .map(|model| RetiredModel {
                id: model.id.to_string(),
                name: model.name.to_string(),
                size_mb: model.size_mb,
                replacement_repo: model.replacement_repo.to_string(),
            })
            .collect()
    }

    /// Supprime tout ce qu'un modèle ONNX retiré a laissé sur le disque, quelle que soit la disposition,
    /// y compris les téléchargements interrompus (`.partial`) et les extractions
    /// (`.extracting`).
    pub fn delete_retired_model(&self, model_id: &str) -> Result<()> {
        let model = RETIRED_ONNX_MODELS
            .iter()
            .find(|model| model.id == model_id)
            .ok_or_else(|| anyhow::anyhow!("Ce n'est pas un ancien modèle : {model_id}"))?;
        for name in model.disk_names {
            for suffix in ["", ".partial", ".extracting"] {
                let path = self.models_dir.join(format!("{name}{suffix}"));
                if path.is_dir() {
                    fs::remove_dir_all(&path)?;
                } else if path.exists() {
                    fs::remove_file(&path)?;
                } else {
                    continue;
                }
                info!("Deleted retired model files at {:?}", path);
            }
        }
        Ok(())
    }

    fn update_download_status(&self) -> Result<()> {
        // Prend un instantané des ids des téléchargements en vol avant de prendre le verrou du registre (les
        // deux verrous ne sont jamais imbriqués), pour qu'une entrée en cours de téléchargement ne soit jamais retirée.
        let downloading_ids: HashSet<String> =
            self.cancel_flags.lock().unwrap().keys().cloned().collect();
        let mut models = self.available_models.lock().unwrap();
        let mut vanished_models: Vec<String> = Vec::new();

        for model in models.values_mut() {
            if let ModelSource::HuggingFace { repo_id, revision } = &model.source {
                // Une copie dans le dossier des modèles compte aussi : c'est ce qui permet de déposer
                // manuellement des fichiers du catalogue.
                let local_path = self.models_dir.join(&model.filename);
                let partial_path = self.models_dir.join(format!("{}.partial", model.filename));
                model.is_downloaded = hf_cached_path(repo_id, revision, &model.filename).is_some()
                    || local_path.exists();
                model.is_downloading = false;
                model.partial_size = partial_path.metadata().map(|m| m.len()).unwrap_or(0);
                // Les entrées d'autres quantifications n'existent que parce que leur fichier a été
                // découvert sur le disque : le catalogue ne propose que la quantification par
                // défaut, elles ne sont donc jamais proposées au téléchargement. Quand le
                // fichier disparaît, l'entrée disparaît avec lui.
                if !model.is_downloaded
                    && !downloading_ids.contains(&model.id)
                    && Self::disappears_when_missing(model)
                {
                    vanished_models.push(model.id.clone());
                }
                continue;
            }
            let model_path = self.models_dir.join(&model.filename);
            let partial_path = self.models_dir.join(format!("{}.partial", model.filename));

            model.is_downloaded = model_path.exists();
            model.is_downloading = false;

            // Lit la taille du fichier partiel s'il existe
            if partial_path.exists() {
                model.partial_size = partial_path.metadata().map(|m| m.len()).unwrap_or(0);
            } else {
                model.partial_size = 0;
            }

            // Les entrées perso sont découvertes à partir de fichiers et n'ont pas de source de
            // téléchargement. Une fois leur fichier disparu, garder l'entrée proposerait une
            // action Télécharger qui ne peut jamais réussir.
            if !model.is_downloaded
                && !downloading_ids.contains(&model.id)
                && Self::disappears_when_missing(model)
            {
                vanished_models.push(model.id.clone());
            }
        }

        for id in vanished_models {
            models.remove(&id);
        }

        Ok(())
    }

    /// Indique si `filename` est une quantification de `repo_id` listée au catalogue autre que
    /// celle par défaut, la seule que le catalogue charge et propose au téléchargement.
    fn is_catalog_alternate_quant(repo_id: &str, filename: &str) -> bool {
        crate::catalog::file_in_catalog(filename, Some(repo_id)).is_some_and(|(desc, file)| {
            desc.default_file()
                .is_some_and(|d| d.filename != file.filename)
        })
    }

    /// Les entrées découvertes uniquement sur le disque doivent disparaître avec leurs
    /// fichiers. Les fichiers par défaut du catalogue restent, pour que l'interface puisse les proposer au téléchargement.
    fn disappears_when_missing(model: &ModelInfo) -> bool {
        model.is_custom
            || match &model.source {
                ModelSource::HuggingFace { repo_id, .. } => {
                    Self::is_catalog_alternate_quant(repo_id, &model.filename)
                }
                _ => false,
            }
    }

    fn selected_model_is_available(models: &HashMap<String, ModelInfo>, model_id: &str) -> bool {
        models
            .get(model_id)
            .is_some_and(|model| model.is_downloaded)
    }

    /// Retire du cache HF les pointeurs d'instantané d'un nom de fichier et ses blobs non partagés.
    /// Tout le reste du dépôt (autres quantifications, refs) est laissé
    /// intact. Renvoie si quelque chose a été retiré, ou l'erreur qui a gardé
    /// le fichier du modèle sur le disque.
    fn delete_hf_cache_file(
        repo_id: &str,
        revision: &str,
        filename: &str,
    ) -> std::io::Result<bool> {
        Self::delete_hf_cache_file_in(&hf_caches(), repo_id, revision, filename)
    }

    /// Retire chaque copie en cache de ce nom de fichier et ses blobs non partagés.
    /// Laisse tranquilles les autres fichiers du dépôt et les dossiers vides.
    fn delete_hf_cache_file_in(
        caches: &[Cache],
        repo_id: &str,
        revision: &str,
        filename: &str,
    ) -> std::io::Result<bool> {
        let pointers = hf_cached_paths_in(caches, repo_id, revision, filename);
        let deleting: HashSet<PathBuf> = pointers.iter().cloned().collect();

        let mut deleted = false;
        for pointer in pointers {
            // Le blob part en premier : s'il ne peut pas être retiré, le pointeur marque
            // toujours le modèle comme téléchargé, ce qui reste vrai.
            match unshared_blob(&pointer, &deleting) {
                Ok(Some(blob)) => {
                    info!("Deleting HF cache blob at: {:?}", blob);
                    deleted |= remove_file_if_present(&blob)?;
                }
                Ok(None) => {}
                // Impossible de savoir de quel blob il s'agit ni s'il est partagé (ex.
                // canonicalize n'est pas pris en charge sur certains volumes Windows) : on garde
                // le blob plutôt que de faire échouer la suppression ou de deviner. Au pire,
                // son espace reste occupé.
                Err(e) => warn!("Keeping HF cache blob for {:?}: {}", pointer, e),
            }
            info!("Deleting HF cache file at: {:?}", pointer);
            deleted |= remove_file_if_present(&pointer)?;
        }

        Ok(deleted)
    }

    fn auto_select_model_if_needed(&self) -> Result<()> {
        let mut settings = get_settings(&self.app_handle);

        // Un modèle ne peut pas rester sélectionné après la disparition de ses fichiers. Les entrées
        // du catalogue restent dans le registre pour pouvoir être retéléchargées : vérifier
        // seulement l'existence de l'id ne suffit donc pas.
        if !settings.selected_model.is_empty() {
            let is_available = {
                let models = self.available_models.lock().unwrap();
                Self::selected_model_is_available(&models, &settings.selected_model)
            };

            // Un modèle retiré présent sur le disque reste sélectionné pour que le front puisse
            // proposer son remplaçant. Il ne peut pas se charger : il n'est pas dans le registre.
            let is_retired = RETIRED_ONNX_MODELS
                .iter()
                .any(|model| model.id == settings.selected_model && self.is_retired_on_disk(model));

            if !is_available && !is_retired {
                info!(
                    "Selected model '{}' is not available on disk; clearing selection",
                    settings.selected_model
                );
                settings.selected_model = String::new();
                write_settings(&self.app_handle, settings.clone());
            }
        }

        // Si l'accueil est encore en attente, on ne sélectionne rien automatiquement juste parce
        // qu'un modèle compatible existe sur le disque ou dans le cache HF partagé.
        // L'étape du modèle de l'accueil doit présenter ce choix explicitement.
        if !settings.onboarding_completed {
            debug!("Skipping model auto-selection until onboarding is complete");
            return Ok(());
        }

        // Si aucun modèle n'est sélectionné, on prend le premier téléchargé, dans le même
        // ordre de classement que celui que reçoit l'interface.
        if settings.selected_model.is_empty() {
            if let Some(available_model) = self
                .get_available_models()
                .into_iter()
                .find(|model| model.is_downloaded)
            {
                info!(
                    "Auto-selecting model: {} ({})",
                    available_model.id, available_model.name
                );

                // Met à jour les réglages avec le modèle sélectionné
                let mut updated_settings = settings;
                updated_settings.selected_model = available_model.id.clone();
                write_settings(&self.app_handle, updated_settings);

                info!("Successfully auto-selected model: {}", available_model.id);
            }
        }

        Ok(())
    }

    /// Découvre les modèles perso de la famille Whisper dans le dossier des modèles : anciens
    /// fichiers GGML `.bin` et fichiers `.gguf` (tous deux chargés via transcribe-cpp).
    /// Saute les fichiers qui correspondent aux noms de fichiers des modèles prédéfinis.
    fn discover_custom_transcribe_models(
        models_dir: &Path,
        available_models: &mut HashMap<String, ModelInfo>,
    ) -> Result<()> {
        if !models_dir.exists() {
            return Ok(());
        }

        // Rassemble les noms de fichiers des modèles prédéfinis à sauter
        let predefined_filenames: HashSet<String> = available_models
            .values()
            .map(|m| m.filename.clone())
            .collect();

        // Examine le dossier des modèles à la recherche de fichiers .bin / .gguf
        for entry in fs::read_dir(models_dir)? {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    warn!("Failed to read directory entry: {}", e);
                    continue;
                }
            };

            let path = entry.path();

            // Saute les dossiers ; le filtre sur les extensions .bin / .gguf est plus bas.
            if !path.is_file() {
                continue;
            }

            let filename = match path.file_name().and_then(|s| s.to_str()) {
                Some(name) => name.to_string(),
                None => continue,
            };

            // Saute les fichiers cachés
            if filename.starts_with('.') {
                continue;
            }

            // Ne traite que les fichiers de modèle de la famille Whisper : anciens GGML `.bin` ou
            // GGUF `.gguf` (tous deux chargés via transcribe-cpp). Tout le reste,
            // y compris les téléchargements `.partial` comme "model.bin.partial", est
            // sauté, puisqu'il ne se termine par aucune des deux extensions. L'ID du modèle est le
            // nom du fichier sans son extension.
            let (model_id, is_gguf) = if let Some(stem) = filename.strip_suffix(".bin") {
                (stem.to_string(), false)
            } else if let Some(stem) = filename.strip_suffix(".gguf") {
                (stem.to_string(), true)
            } else {
                continue;
            };

            // Saute les fichiers des modèles prédéfinis, et le détecteur de langue (qui
            // peut être déposé ici), qui n'est pas un modèle de transcription.
            if predefined_filenames.contains(&filename)
                || crate::catalog::LANGUAGE_DETECTOR
                    .as_ref()
                    .is_some_and(|detector| detector.filename == filename)
            {
                continue;
            }

            // Un fichier qui correspond à N'IMPORTE QUELLE quantification listée au catalogue apparaît comme ce
            // modèle du catalogue (nom, description et scores complets, nom suffixé par la quantification
            // hors défaut) au lieu d'une entrée perso anonyme. (Les quantifications
            // par défaut n'arrivent jamais ici : elles sont dans `predefined_filenames`.)
            if let Some((desc, quant_file)) = crate::catalog::file_in_catalog(&filename, None) {
                let info = desc.to_model_info_for_file(
                    quant_file,
                    &DiskStatus {
                        is_downloaded: true,
                        ..Default::default()
                    },
                );
                if !available_models.contains_key(&info.id) {
                    info!(
                        "Discovered catalog quant in models dir: {} ({})",
                        info.id, filename
                    );
                    available_models.insert(info.id.clone(), info);
                }
                continue;
            }

            // Saute si l'ID du modèle existe déjà (ne devrait pas arriver, mais par prudence)
            if available_models.contains_key(&model_id) {
                continue;
            }

            // Génère le nom d'affichage : remplace - et _ par une espace, met une majuscule aux mots
            let fallback_display_name = model_id
                .replace(['-', '_'], " ")
                .split_whitespace()
                .map(|word| {
                    let mut chars = word.chars();
                    match chars.next() {
                        None => String::new(),
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");

            // Lit la taille du fichier en Mo
            let size_mb = match path.metadata() {
                Ok(meta) => meta.len() / (1024 * 1024),
                Err(e) => {
                    warn!("Failed to get metadata for {}: {}", filename, e);
                    0
                }
            };

            // Sonde les en-têtes GGUF pour les capacités annoncées, pour qu'un modèle
            // déposé présente streaming, traduction et langues exactement comme un
            // modèle téléchargé par l'app. Les anciens fichiers `.bin` n'ont pas d'en-tête GGUF :
            // ils restent « inconnus » jusqu'à ce que transcribe-cpp les réconcilie au chargement.
            let probe = if is_gguf {
                GgufHeaderProber.probe_file(&path)
            } else {
                CapabilityProbe::default()
            };
            let caps = local_caps(&probe);
            let display_name = probed_display_name(&probe).unwrap_or(fallback_display_name);

            info!(
                "Discovered custom transcribe-cpp model: {} ({}, {} MB, streaming={})",
                model_id, filename, size_mb, caps.supports_streaming
            );

            available_models.insert(
                model_id.clone(),
                ModelInfo {
                    id: model_id,
                    name: display_name,
                    description: "Not officially supported".to_string(),
                    filename,
                    source: ModelSource::Local, // déjà sur le disque ; rien à télécharger
                    size_mb,
                    is_downloaded: true, // Déjà présent sur le disque
                    is_downloading: false,
                    partial_size: 0,
                    accuracy_score: 0.0, // Sentinelle : l'interface masque les barres de score quand les deux valent 0
                    speed_score: 0.0,
                    supports_translation: caps.supports_translation,
                    is_recommended: false,
                    supported_languages: caps.supported_languages,
                    supports_language_selection: caps.supports_language_selection,
                    is_custom: true,
                    supports_streaming: caps.supports_streaming,
                    supports_language_detection: caps.supports_language_detection,
                },
            );
        }

        Ok(())
    }

    /// Découvre les modèles GGUF compatibles transcribe-cpp déjà présents dans le
    /// cache Hugging Face partagé, pour que les modèles téléchargés par l'app (ou par tout autre
    /// outil) apparaissent dans « Tes modèles » sans nouveau téléchargement. Seules les architectures
    /// que transcribe-cpp reconnaît sont présentées ; les GGUF quelconques (ex. LLM) qui
    /// partagent le cache sont ignorés.
    fn discover_hf_cache_models(available_models: &mut HashMap<String, ModelInfo>) {
        for cache in hf_caches() {
            Self::discover_hf_cache_models_in(cache.path(), available_models);
        }
    }

    /// Examine une racine de cache Hugging Face (`<cache>/models--*`) à la recherche d'instantanés GGUF.
    /// Séparé de [`Self::discover_hf_cache_models`] pour pouvoir être testé sur
    /// un dossier de cache synthétique.
    fn discover_hf_cache_models_in(
        cache_root: &Path,
        available_models: &mut HashMap<String, ModelInfo>,
    ) {
        if !cache_root.is_dir() {
            return;
        }

        // Paires dépôt+fichier déjà représentées (ex. modèles recommandés ou ajoutés), pour que
        // le même fichier ne soit pas listé deux fois.
        let known_hf: HashSet<(String, String)> = available_models
            .values()
            .filter_map(|m| match &m.source {
                ModelSource::HuggingFace { repo_id, .. } => {
                    Some((repo_id.clone(), m.filename.clone()))
                }
                _ => None,
            })
            .collect();

        let prober = GgufHeaderProber;

        let entries = match fs::read_dir(cache_root) {
            Ok(entries) => entries,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            let folder = entry.file_name();
            let folder = folder.to_string_lossy();
            let Some(rest) = folder.strip_prefix("models--") else {
                continue;
            };
            // Inverse le nommage des dossiers de hf-hub `org/name` -> `models--org--name`.
            let repo_id = rest.replace("--", "/");

            let caches = [Cache::new(cache_root.to_path_buf())];
            for snapshot in hf_snapshot_paths(&caches, &repo_id, "main") {
                let Some(revision) = snapshot.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let Ok(files) = fs::read_dir(&snapshot) else {
                    continue;
                };

                for file in files.flatten() {
                    let fname = file.file_name().to_string_lossy().to_string();
                    if !fname.ends_with(".gguf") || !file.path().is_file() {
                        continue;
                    }
                    if known_hf.contains(&(repo_id.clone(), fname.clone())) {
                        continue;
                    }
                    let model_id = format!("{}/{}", repo_id, fname);
                    if available_models.contains_key(&model_id) {
                        continue;
                    }

                    // Les quantifications listées au catalogue (même dépôt) apparaissent avec toutes les
                    // métadonnées du catalogue (nom suffixé par la quantification hors défaut) et sautent
                    // la sonde d'en-tête (le catalogue fait autorité pour ses propres
                    // modèles). Tout le reste garde le chemin générique par sonde.
                    if let Some((desc, quant_file)) =
                        crate::catalog::file_in_catalog(&fname, Some(&repo_id))
                    {
                        let info = desc.to_model_info_for_file(
                            quant_file,
                            &DiskStatus {
                                is_downloaded: true,
                                ..Default::default()
                            },
                        );
                        info!(
                            "Discovered catalog quant in HF cache: {} ({})",
                            info.id, repo_id
                        );
                        available_models.insert(info.id.clone(), info);
                        continue;
                    }

                    let path = snapshot.join(&fname);
                    let probe = prober.probe_file(&path);
                    // Ne présente que les modèles que transcribe-cpp reconnaît.
                    if probe.verdict != Compatibility::Compatible {
                        continue;
                    }
                    let caps = local_caps(&probe);

                    let size_mb = path
                        .metadata()
                        .map(|m| m.len() / (1024 * 1024))
                        .unwrap_or(0);
                    let display = probed_display_name(&probe)
                        .unwrap_or_else(|| fname.trim_end_matches(".gguf").to_string());

                    info!("Discovered HF cache model: {} ({})", model_id, repo_id);
                    available_models.insert(
                        model_id.clone(),
                        ModelInfo {
                            id: model_id,
                            name: display,
                            description: format!("From Hugging Face cache: {}", repo_id),
                            filename: fname,
                            source: ModelSource::HuggingFace {
                                repo_id: repo_id.clone(),
                                revision: revision.to_string(),
                            },
                            size_mb,
                            is_downloaded: true,
                            is_downloading: false,
                            partial_size: 0,
                            accuracy_score: 0.0,
                            speed_score: 0.0,
                            supports_translation: caps.supports_translation,
                            is_recommended: false,
                            supported_languages: caps.supported_languages,
                            supports_language_selection: caps.supports_language_selection,
                            is_custom: false,
                            supports_streaming: caps.supports_streaming,
                            supports_language_detection: caps.supports_language_detection,
                        },
                    );
                }
            }
        }
    }

    /// Télécharge un modèle issu de Hugging Face dans le cache HF partagé via
    /// hf-hub, en signalant la progression par le même événement `model-download-progress`
    /// que le chemin par URL. Utilise le cache standard de hf-hub, mais désactive volontairement
    /// l'authentification, puisque tous les dépôts du catalogue sont publics.
    /// Un modèle qui a besoin du détecteur de langue le reçoit d'abord, dans une seule barre.
    async fn download_hf_model(
        &self,
        model_info: &ModelInfo,
        repo_id: String,
        revision: String,
    ) -> Result<()> {
        let model_id = model_info.id.clone();
        let filename = model_info.filename.clone();

        // Déjà dans le cache partagé (peut-être par un autre outil), ou déposé
        // dans le dossier des modèles (installation manuelle) ?
        let model_present = hf_cached_path(&repo_id, &revision, &filename).is_some()
            || self.models_dir.join(&filename).exists();
        let detector = self.missing_detector_for(model_info);
        if model_present && detector.is_none() {
            self.update_download_status()?;
            let _ = self.app_handle.emit("model-download-complete", &model_id);
            return Ok(());
        }

        // Marque le téléchargement ; le garde remet le drapeau à zéro sur tout chemin d'erreur.
        {
            let mut models = self.available_models.lock().unwrap();
            if let Some(model) = models.get_mut(&model_id) {
                model.is_downloading = true;
            }
        }

        // Enregistre un jeton d'annulation pour que `cancel_download` puisse interrompre ce
        // transfert rapidement. Le garde le retire sur chaque chemin de sortie.
        let cancel_token = CancellationToken::new();
        {
            let mut flags = self.cancel_flags.lock().unwrap();
            flags.insert(model_id.clone(), cancel_token.clone());
        }

        let mut cleanup = DownloadCleanup {
            available_models: &self.available_models,
            cancel_flags: &self.cancel_flags,
            model_id: model_id.clone(),
            disarmed: false,
        };

        // Le détecteur, puis le modèle, dans une seule barre : les octets du détecteur viennent
        // en premier, sur le total des deux fichiers.
        let mut offset = 0;
        if let Some(detector) = detector {
            let model_bytes = if model_present {
                0
            } else {
                crate::catalog::file_in_catalog(&filename, Some(&repo_id))
                    .map(|(_, file)| file.size_bytes)
                    .unwrap_or(model_info.size_mb * 1024 * 1024)
            };
            let progress = ProgressTarget {
                model_id: model_id.clone(),
                offset: 0,
                total: Some(detector.size_bytes + model_bytes),
            };
            match self.fetch_language_detector(progress, &cancel_token).await {
                Ok(true) => offset = detector.size_bytes,
                Ok(false) => {
                    info!("HF download cancelled for: {}", model_id);
                    return Ok(());
                }
                // Le modèle fonctionne sans lui : Auto se rabat sur la première
                // langue préférée et le sélecteur de langue propose le
                // téléchargement, son absence ne prive donc pas l'utilisateur du modèle.
                Err(e) => warn!(
                    "Language detector download failed; continuing with {}: {:#}",
                    model_id, e
                ),
            }
        }

        if !model_present {
            let transfer = FileTransfer {
                label: &model_id,
                repo_id: &repo_id,
                revision: &revision,
                filename: &filename,
                progress: ProgressTarget {
                    model_id: model_id.clone(),
                    offset,
                    total: None,
                },
            };
            if !self.fetch_hf_file(&transfer, &cancel_token).await? {
                return Ok(());
            }
        }

        cleanup.disarmed = true;
        self.update_download_status()?;
        self.cancel_flags.lock().unwrap().remove(&model_id);
        let _ = self.app_handle.emit("model-download-complete", &model_id);
        info!("HF model {} downloaded", model_id);
        Ok(())
    }

    /// Le détecteur de langue, quand `model` en a besoin pour Auto et qu'il n'est pas sur
    /// le disque.
    fn missing_detector_for(
        &self,
        model: &ModelInfo,
    ) -> Option<&'static crate::catalog::LanguageDetectorFile> {
        let languages = crate::language_detection::policy::ModelLanguages {
            languages: &model.supported_languages,
            detects: model.supports_language_detection,
            streaming: model.supports_streaming,
        };
        if !crate::language_detection::policy::requires_language_detector(&languages)
            || self.language_detector_path().is_some()
        {
            return None;
        }
        crate::catalog::LANGUAGE_DETECTOR.as_ref()
    }

    /// Télécharge le détecteur de langue seul, suivi et annulé sous
    /// [`LANGUAGE_DETECTOR_ID`] comme un modèle.
    pub async fn download_language_detector(&self) -> Result<()> {
        let cancel_token = CancellationToken::new();
        self.cancel_flags
            .lock()
            .unwrap()
            .insert(LANGUAGE_DETECTOR_ID.to_string(), cancel_token.clone());
        let fetched = self
            .fetch_language_detector(ProgressTarget::own(LANGUAGE_DETECTOR_ID), &cancel_token)
            .await;
        self.cancel_flags
            .lock()
            .unwrap()
            .remove(LANGUAGE_DETECTOR_ID);
        if fetched? {
            let _ = self
                .app_handle
                .emit("model-download-complete", LANGUAGE_DETECTOR_ID);
        }
        Ok(())
    }

    /// Récupère le détecteur de langue s'il n'est pas sur le disque. Un transfert à la
    /// fois : un second appelant attend, puis trouve le fichier en place. `Ok(false)` en cas
    /// d'annulation.
    async fn fetch_language_detector(
        &self,
        progress: ProgressTarget,
        cancel_token: &CancellationToken,
    ) -> Result<bool> {
        let detector = crate::catalog::LANGUAGE_DETECTOR
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("The catalog names no language detector"))?;
        let _single = tokio::select! {
            guard = self.detector_download.lock() => guard,
            _ = cancel_token.cancelled() => return Ok(false),
        };
        if self.language_detector_path().is_some() {
            return Ok(true);
        }
        let transfer = FileTransfer {
            label: "the language detector",
            repo_id: &detector.repo_id,
            revision: &detector.revision,
            filename: &detector.filename,
            progress,
        };
        self.fetch_hf_file(&transfer, cancel_token).await
    }

    /// Récupère un fichier depuis Hugging Face dans le cache partagé, avec nouveaux essais.
    /// `Ok(false)` en cas d'annulation (partiel gardé pour la reprise).
    async fn fetch_hf_file(
        &self,
        transfer: &FileTransfer<'_>,
        cancel_token: &CancellationToken,
    ) -> Result<bool> {
        let model_id = transfer.label;
        let repo_id = transfer.repo_id.to_string();
        let revision = transfer.revision.to_string();
        let filename = transfer.filename;
        let cancel_token = cancel_token.clone();

        info!(
            "Downloading {} from {}@{} ({})",
            model_id, repo_id, revision, filename
        );

        // hf-hub n'a pas de mécanisme interne de nouvel essai qui fonctionne (ses réglages de retry sont
        // codés en dur à zéro) : une seule panne passagère (connexion coupée, un 429
        // de l'endpoint resolve, un hoquet du CDN) ferait sinon échouer tout le
        // téléchargement. Chaque tentative reprend à partir du marqueur de décalage validé
        // `.sync.part` : un nouvel essai ne récupère donc que ce que la tentative ratée
        // n'avait pas fini.
        // On commence modérément en parallèle pour le débit d'un réseau normal, puis on reste
        // séquentiel après le premier échec. Huit connexions simultanées ont
        // toutes été réinitialisées sur un réseau touché dans #1579, alors qu'un seul flux
        // a réussi ; quatre est une voie rapide moins agressive, et chaque nouvel essai utilise
        // le schéma de requête connu pour être compatible.
        const ATTEMPT_STREAMS: [usize; 4] = [4, 1, 1, 1];
        let mut attempt: usize = 1;
        let hf_error = loop {
            let stream_count = ATTEMPT_STREAMS[attempt - 1];
            info!(
                "HF download attempt {}/{} for {} using {} concurrent stream(s)",
                attempt,
                ATTEMPT_STREAMS.len(),
                model_id,
                stream_count
            );

            // Un nouveau client par tentative, pour qu'une connexion coincée lors de l'essai
            // précédent ne puisse pas empoisonner le suivant.
            let api = ApiBuilder::from_env()
                // Ignore les identifiants en cache et ceux fournis par l'environnement. Un jeton périmé
                // peut faire échouer l'authentification de téléchargements pourtant publics.
                .with_token(None)
                .with_progress(false)
                .with_max_files(stream_count)
                .build()
                .map_err(|e| anyhow::anyhow!("Failed to init Hugging Face API: {}", e))?;
            let repo = api.repo(Repo::with_revision(
                repo_id.clone(),
                RepoType::Model,
                revision.clone(),
            ));
            let progress =
                HfDownloadProgress::new(self.app_handle.clone(), transfer.progress.clone());

            // hf-hub n'a pas de délais internes : une connexion coincée bloquerait sinon
            // cette tentative indéfiniment et la boucle de nouvel essai ne se
            // déclencherait jamais. Le chien de garde annule un
            // jeton enfant propre à la tentative quand la progression stagne ; une annulation de l'utilisateur
            // sur le parent se propage par ce même enfant. Chaque réveil
            // réémet aussi la progression, pour que le débit affiché décroisse pendant une accalmie.
            let attempt_token = cancel_token.child_token();
            let watchdog = tokio::spawn({
                let probe = progress.clone();
                let attempt_token = attempt_token.clone();
                async move {
                    loop {
                        tokio::time::sleep(PROGRESS_TICK).await;
                        if attempt_token.is_cancelled() {
                            break;
                        }
                        probe.tick();
                        if probe.last_activity().elapsed() > DOWNLOAD_STALL_TIMEOUT {
                            attempt_token.cancel();
                            break;
                        }
                    }
                }
            });
            // hf-hub n'observe son jeton que dans la boucle des blocs : la requête de
            // métadonnées/résolution et le verrou du cache passent avant, donc un blocage
            // à ce stade ignorerait complètement l'annulation. On met tout le future en concurrence
            // avec le jeton : sur annulation, on accorde un court délai de grâce pour qu'une tentative
            // qui EST dans la boucle des blocs se déroule proprement (en validant le
            // décalage de reprise `.sync.part`), puis on lâche carrément le future,
            // ce qui interrompt la requête dans laquelle il était coincé.
            let mut download = std::pin::pin!(repo.download_with_progress_cancellable(
                filename,
                progress,
                attempt_token.clone()
            ));
            let result = tokio::select! {
                r = &mut download => r,
                _ = attempt_token.cancelled() => {
                    match tokio::time::timeout(Duration::from_secs(5), &mut download).await {
                        Ok(r) => r,
                        Err(_) => Err(hf_hub::api::tokio::ApiError::Cancelled),
                    }
                }
            };
            watchdog.abort();

            match result {
                Ok(_) => break None,
                Err(hf_hub::api::tokio::ApiError::Cancelled) if cancel_token.is_cancelled() => {
                    // L'utilisateur a annulé. hf-hub laisse le `.sync.part` partiellement
                    // téléchargé dans le cache partagé : une tentative ultérieure reprend donc
                    // au lieu de recommencer. Le garde remet is_downloading à zéro et
                    // lâche le jeton ; `cancel_download` a déjà émis
                    // `model-download-cancelled`.
                    info!("HF download cancelled for: {}", model_id);
                    return Ok(false);
                }
                Err(hf_hub::api::tokio::ApiError::Cancelled) => {
                    let err = anyhow::anyhow!(
                        "transfer stalled: no progress for {}s",
                        DOWNLOAD_STALL_TIMEOUT.as_secs()
                    );
                    // C'est peut-être une tentative parallèle qui a coincé le réseau. On laisse
                    // une courte pause au pool de connexions, puis on réessaie une fois par
                    // le chemin à flux unique connu pour être compatible. Un blocage
                    // séquentiel a déjà coûté DOWNLOAD_STALL_TIMEOUT : d'autres
                    // nouveaux essais ne feraient sans doute que le répéter.
                    if stream_count == 1 || attempt >= ATTEMPT_STREAMS.len() {
                        break Some(err);
                    }
                    let delay = Duration::from_secs(1_u64 << attempt);
                    warn!(
                        "HF download attempt {}/{} stalled for {} using {} concurrent stream(s); retrying with {} stream(s) in {}s",
                        attempt,
                        ATTEMPT_STREAMS.len(),
                        model_id,
                        stream_count,
                        ATTEMPT_STREAMS[attempt],
                        delay.as_secs()
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = cancel_token.cancelled() => {
                            info!("HF download cancelled for: {}", model_id);
                            return Ok(false);
                        }
                    }
                    attempt += 1;
                }
                Err(e) => {
                    // {:?} garde la chaîne des sources d'erreur (reset, TLS ou délai) ;
                    // Display la tronque en "error sending request".
                    let err = anyhow::anyhow!("{:?}", e);
                    if attempt >= ATTEMPT_STREAMS.len() {
                        break Some(err);
                    }
                    let delay = Duration::from_secs(1_u64 << attempt);
                    warn!(
                        "HF download attempt {}/{} failed for {} using {} concurrent stream(s): {}; retrying with {} stream(s) in {}s",
                        attempt,
                        ATTEMPT_STREAMS.len(),
                        model_id,
                        stream_count,
                        err,
                        ATTEMPT_STREAMS[attempt],
                        delay.as_secs()
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = cancel_token.cancelled() => {
                            info!("HF download cancelled for: {}", model_id);
                            return Ok(false);
                        }
                    }
                    attempt += 1;
                }
            }
        };

        if let Some(hf_error) = hf_error {
            // `attempt`, pas la longueur du calendrier : un blocage séquentiel sort plus tôt de la boucle.
            error!(
                "HF download failed for {} after {} attempt(s): {:?}",
                model_id, attempt, hf_error
            );
            return Err(anyhow::anyhow!(
                "Hugging Face download failed after {} attempt(s): {}",
                attempt,
                hf_error
            ));
        }

        Ok(true)
    }

    pub async fn download_model(&self, model_id: &str) -> Result<()> {
        let model_info = {
            let models = self.available_models.lock().unwrap();
            models.get(model_id).cloned()
        };

        let model_info =
            model_info.ok_or_else(|| anyhow::anyhow!("Modèle introuvable : {model_id}"))?;

        let (url, expected_sha256) = match &model_info.source {
            ModelSource::Url { url, sha256 } => (url.clone(), sha256.clone()),
            ModelSource::HuggingFace { repo_id, revision } => {
                return self
                    .download_hf_model(&model_info, repo_id.clone(), revision.clone())
                    .await;
            }
            ModelSource::Local => {
                return Err(anyhow::anyhow!(
                    "Ce modèle n'a pas de source de téléchargement."
                ));
            }
        };
        let model_path = self.models_dir.join(&model_info.filename);
        let partial_path = self
            .models_dir
            .join(format!("{}.partial", model_info.filename));

        // Ne télécharge pas si une version complète existe déjà
        if model_path.exists() {
            // Nettoie tout fichier partiel éventuel
            if partial_path.exists() {
                let _ = fs::remove_file(&partial_path);
            }
            self.update_download_status()?;
            return Ok(());
        }

        // Marque le téléchargement en cours
        {
            let mut models = self.available_models.lock().unwrap();
            if let Some(model) = models.get_mut(model_id) {
                model.is_downloading = true;
            }
        }

        // Crée le jeton d'annulation de ce téléchargement
        let cancel_token = CancellationToken::new();
        {
            let mut flags = self.cancel_flags.lock().unwrap();
            flags.insert(model_id.to_string(), cancel_token.clone());
        }

        // Le garde assure le nettoyage de is_downloading et cancel_flags sur chaque
        // chemin d'erreur. Désarmé seulement en cas de succès (qui règle is_downloaded = true).
        let mut cleanup = DownloadCleanup {
            available_models: &self.available_models,
            cancel_flags: &self.cancel_flags,
            model_id: model_id.to_string(),
            disarmed: false,
        };

        // Les sources URL ne portent aucune taille qui fasse autorité : l'utilitaire se rabat donc sur
        // le content-length du serveur pour la progression et les contrôles de complétude.
        match self
            .download_http_resumable(
                &ProgressTarget::own(model_id),
                &url,
                &partial_path,
                None,
                expected_sha256.as_deref(),
                &cancel_token,
            )
            .await?
        {
            HttpDownloadOutcome::Cancelled => {
                info!("Download cancelled for: {}", model_id);
                // Garde le fichier partiel pour la reprise.
                // Le garde gère le nettoyage de is_downloading + cancel_flags au drop.
                return Ok(());
            }
            HttpDownloadOutcome::Completed => {}
        }

        fs::rename(&partial_path, &model_path)?;

        // Désarme le garde : le chemin de succès fait son propre nettoyage, car il
        // règle en plus is_downloaded = true.
        cleanup.disarmed = true;
        {
            let mut models = self.available_models.lock().unwrap();
            if let Some(model) = models.get_mut(model_id) {
                model.is_downloading = false;
                model.is_downloaded = true;
                model.partial_size = 0;
            }
        }
        self.cancel_flags.lock().unwrap().remove(model_id);

        // Émet l'événement de fin
        let _ = self.app_handle.emit("model-download-complete", model_id);

        info!(
            "Successfully downloaded model {} to {:?}",
            model_id, model_path
        );

        Ok(())
    }

    pub fn delete_model(&self, model_id: &str) -> Result<()> {
        debug!("ModelManager: delete_model called for: {}", model_id);

        let model_info = {
            let models = self.available_models.lock().unwrap();
            models.get(model_id).cloned()
        };

        let model_info =
            model_info.ok_or_else(|| anyhow::anyhow!("Modèle introuvable : {model_id}"))?;

        debug!("ModelManager: Found model info: {:?}", model_info);

        if let ModelSource::HuggingFace { repo_id, revision } = &model_info.source {
            // Seulement le fichier propre à cette entrée, chacune de ses copies en cache. Les autres
            // quantifications du dépôt sont des entrées séparées : supprimer le Q8_0
            // par défaut ne doit pas emporter le Q5_K_M d'un utilisateur. Par décision
            // produit, ceci supprime définitivement de chaque cache HF, y compris un cache
            // partagé avec d'autres apps. Un fichier impossible à retirer (en cours d'utilisation sous
            // Windows, permissions) fait échouer la suppression pour que l'interface le dise ; les copies
            // retirées avant restent retirées, et l'entrée continue d'apparaître comme
            // téléchargée tant qu'il reste une copie.
            let mut deleted = Self::delete_hf_cache_file(repo_id, revision, &model_info.filename)?;
            // Retire aussi une copie dans le dossier des modèles (dépôt manuel)
            // et tout partiel avec reprise à côté.
            for path in [
                self.models_dir.join(&model_info.filename),
                self.models_dir
                    .join(format!("{}.partial", model_info.filename)),
            ] {
                if path.exists() {
                    info!("Deleting model file at: {:?}", path);
                    fs::remove_file(&path)?;
                    deleted = true;
                }
            }
            // Des fichiers déjà absents (ex. retirés hors de l'app) ne sont pas un échec :
            // la suppression est idempotente, il faut donc quand même continuer et effacer
            // l'entrée « Téléchargé » périmée plutôt que d'échouer et de la laisser coincée.
            if !deleted {
                debug!(
                    "ModelManager: no HF cache/model files found on disk for {}; clearing stale entry",
                    model_id
                );
            }
            // Les autres quantifications n'existent que tant que leurs fichiers sont sur le disque.
            if Self::is_catalog_alternate_quant(repo_id, &model_info.filename) {
                self.available_models.lock().unwrap().remove(model_id);
            }
            self.update_download_status()?;
            let _ = self.app_handle.emit("model-deleted", model_id);
            return Ok(());
        }

        let model_path = self.models_dir.join(&model_info.filename);
        let partial_path = self
            .models_dir
            .join(format!("{}.partial", model_info.filename));
        debug!("ModelManager: Model path: {:?}", model_path);
        debug!("ModelManager: Partial path: {:?}", partial_path);

        let mut deleted_something = false;

        // Supprime le fichier complet du modèle s'il existe
        if model_path.exists() {
            info!("Deleting model file at: {:?}", model_path);
            fs::remove_file(&model_path)?;
            info!("Model file deleted successfully");
            deleted_something = true;
        }

        // Supprime le fichier partiel s'il existe
        if partial_path.exists() {
            info!("Deleting partial file at: {:?}", partial_path);
            fs::remove_file(&partial_path)?;
            info!("Partial file deleted successfully");
            deleted_something = true;
        }

        // Des fichiers déjà absents (ex. retirés hors de l'app) ne sont pas un échec :
        // la suppression est idempotente, il faut donc quand même continuer et effacer
        // l'entrée « Téléchargé » périmée plutôt que d'échouer et de la laisser coincée.
        if !deleted_something {
            debug!(
                "ModelManager: no files found on disk for {}; clearing stale entry",
                model_id
            );
        }

        // Les modèles perso doivent être entièrement retirés de la liste, puisqu'ils
        // n'ont pas d'URL de téléchargement et ne peuvent pas être retéléchargés
        if model_info.is_custom {
            let mut models = self.available_models.lock().unwrap();
            models.remove(model_id);
            debug!("ModelManager: removed custom model from available models");
        } else {
            // Met à jour l'état de téléchargement (marque les modèles prédéfinis comme non téléchargés)
            self.update_download_status()?;
            debug!("ModelManager: download status updated");
        }

        // Émet un événement pour prévenir l'interface
        let _ = self.app_handle.emit("model-deleted", model_id);

        Ok(())
    }

    /// Réconcilie un modèle annoncé comme téléchargé mais dont le chemin a
    /// disparu depuis. Volontairement plus étroit qu'un réexamen complet : ne
    /// tourne qu'après un constat définitif d'absence du chemin et ne peut pas perturber un
    /// téléchargement en vol sans rapport.
    fn mark_model_unavailable(&self, model_id: &str) {
        let removed = {
            let mut models = self.available_models.lock().unwrap();
            let should_remove = models
                .get(model_id)
                .is_some_and(Self::disappears_when_missing);
            if should_remove {
                models.remove(model_id);
                true
            } else if let Some(model) = models.get_mut(model_id) {
                model.is_downloaded = false;
                false
            } else {
                return;
            }
        };

        if removed {
            info!("Removing vanished discovered model '{}'", model_id);
        } else {
            info!("Marking model '{}' as unavailable on disk", model_id);
        }
        // On garde ici la préférence enregistrée : un moteur déjà chargé peut
        // encore être utilisable, et retélécharger ce modèle devrait la rétablir.
        // Le démarrage et le Réexamen explicite font le nettoyage plus large de la sélection.
        let _ = self.app_handle.emit("models-updated", ());
    }

    pub fn get_model_path(&self, model_id: &str) -> Result<PathBuf> {
        const MODEL_FILE_MISSING: &str =
            "Le fichier du modèle est introuvable. Télécharge-le de nouveau dans Modèles.";
        let model_info = self
            .get_model_info(model_id)
            .ok_or_else(|| anyhow::anyhow!("Modèle introuvable : {model_id}"))?;

        if !model_info.is_downloaded {
            return Err(anyhow::anyhow!(
                crate::voice::error_text::MODEL_NOT_DOWNLOADED
            ));
        }

        // S'assure de ne pas renvoyer de fichiers ou dossiers partiels
        if model_info.is_downloading {
            return Err(anyhow::anyhow!(
                "Le modèle est en cours de téléchargement. Attends la fin du téléchargement."
            ));
        }

        if let ModelSource::HuggingFace { repo_id, revision } = &model_info.source {
            if let Some(path) = hf_cached_path(repo_id, revision, &model_info.filename) {
                return Ok(path);
            }
            // Dépôt manuel dans le dossier des modèles.
            // Le fichier complet n'apparaît qu'après vérification : un
            // `.partial` périmé à côté n'est qu'un reste sans importance, pas un veto.
            // On l'efface au lieu de déclarer le modèle absent.
            let local_path = self.models_dir.join(&model_info.filename);
            if local_path.exists() {
                let partial_path = self
                    .models_dir
                    .join(format!("{}.partial", model_info.filename));
                if partial_path.exists() {
                    let _ = fs::remove_file(&partial_path);
                }
                return Ok(local_path);
            }
            self.mark_model_unavailable(model_id);
            warn!(
                "Complete model file not found in HF cache or models dir: {}",
                model_id
            );
            return Err(anyhow::anyhow!(MODEL_FILE_MISSING));
        }

        let model_path = self.models_dir.join(&model_info.filename);
        let partial_path = self
            .models_dir
            .join(format!("{}.partial", model_info.filename));

        if !model_path.exists() {
            self.mark_model_unavailable(model_id);
            warn!("Complete model file not found: {}", model_id);
            return Err(anyhow::anyhow!(MODEL_FILE_MISSING));
        }
        if partial_path.exists() {
            return Err(anyhow::anyhow!(
                "Le fichier du modèle est incomplet. Relance son téléchargement."
            ));
        }
        Ok(model_path)
    }

    /// Le fichier du détecteur de langue parlée, quand il est entièrement sur le disque : dans le
    /// cache HF, ou dans le dossier des modèles (dépôt manuel).
    pub fn language_detector_path(&self) -> Option<PathBuf> {
        let detector = crate::catalog::LANGUAGE_DETECTOR.as_ref()?;
        hf_cached_path(&detector.repo_id, &detector.revision, &detector.filename).or_else(|| {
            let local = self.models_dir.join(&detector.filename);
            local.is_file().then_some(local)
        })
    }

    pub fn cancel_download(&self, model_id: &str) -> Result<()> {
        debug!("ModelManager: cancel_download called for: {}", model_id);

        // Déclenche le jeton d'annulation pour arrêter le téléchargement. Le chemin HF
        // interrompt ses tâches de blocs en vol et se déroule rapidement ; le chemin URL
        // l'observe au bloc suivant de sa boucle de flux.
        {
            let flags = self.cancel_flags.lock().unwrap();
            if let Some(token) = flags.get(model_id) {
                token.cancel();
                info!("Cancellation token triggered for: {}", model_id);
            } else {
                warn!("No active download found for: {}", model_id);
            }
        }

        // Met à jour l'état immédiatement pour la réactivité de l'interface
        {
            let mut models = self.available_models.lock().unwrap();
            if let Some(model) = models.get_mut(model_id) {
                model.is_downloading = false;
            }
        }

        // Met à jour l'état de téléchargement pour refléter la situation actuelle
        self.update_download_status()?;

        // Émet l'événement d'annulation pour que tous les composants d'interface effacent leur état
        let _ = self.app_handle.emit("model-download-cancelled", model_id);

        info!("Download cancellation initiated for: {}", model_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detector_then_model_report_as_one_bar() {
        // Détecteur de 45 Mo, puis modèle de 700 Mo : une seule barre de 0 à 745 Mo.
        let detector = ProgressTarget {
            model_id: "m".into(),
            offset: 0,
            total: Some(745),
        };
        let p = detector.progress(45, 45, None);
        assert_eq!((p.model_id.as_str(), p.downloaded, p.total), ("m", 45, 745));

        let model = ProgressTarget {
            model_id: "m".into(),
            offset: 45,
            total: None,
        };
        let p = model.progress(350, 700, Some(1.0));
        assert_eq!((p.downloaded, p.total), (395, 745));
    }
    use std::fs::File;
    use std::io::Write;
    use tempfile::TempDir;

    fn add_cached_model(cache: &Path, repo_id: &str, revision: &str, filename: &str) -> PathBuf {
        let repo_dir = cache.join(format!("models--{}", repo_id.replace('/', "--")));
        let snapshot = repo_dir.join("snapshots").join(revision).join(filename);
        fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        fs::create_dir_all(repo_dir.join("refs")).unwrap();
        fs::write(repo_dir.join("refs").join(revision), revision).unwrap();
        fs::write(&snapshot, b"model").unwrap();
        snapshot
    }

    #[test]
    fn test_hf_cached_path_falls_back_to_legacy_cache() {
        let active = TempDir::new().unwrap();
        let legacy = TempDir::new().unwrap();
        let expected = add_cached_model(
            legacy.path(),
            "handy-computer/test-model",
            "old-revision",
            "model.gguf",
        );
        let caches = vec![
            Cache::new(active.path().to_path_buf()),
            Cache::new(legacy.path().to_path_buf()),
        ];

        assert_eq!(
            hf_cached_path_in(
                &caches,
                "handy-computer/test-model",
                "old-revision",
                "model.gguf"
            ),
            Some(expected)
        );
    }

    #[test]
    fn test_hf_cached_path_prefers_active_cache() {
        let active = TempDir::new().unwrap();
        let legacy = TempDir::new().unwrap();
        let expected = add_cached_model(
            active.path(),
            "handy-computer/test-model",
            "revision",
            "model.gguf",
        );
        add_cached_model(
            legacy.path(),
            "handy-computer/test-model",
            "revision",
            "model.gguf",
        );
        let caches = vec![
            Cache::new(active.path().to_path_buf()),
            Cache::new(legacy.path().to_path_buf()),
        ];

        assert_eq!(
            hf_cached_path_in(
                &caches,
                "handy-computer/test-model",
                "revision",
                "model.gguf"
            ),
            Some(expected)
        );
    }

    /// Un fichier dans l'instantané `commit` sans aucune ref qui pointe vers lui : c'est ainsi que
    /// huggingface_hub laisse un téléchargement fait à une révision de commit, et à quoi ressemble un
    /// commit épinglé antérieur une fois que le catalogue a avancé.
    fn add_unreferenced_snapshot_file(
        cache: &Path,
        repo_id: &str,
        commit: &str,
        filename: &str,
    ) -> PathBuf {
        let path = cache
            .join(format!("models--{}", repo_id.replace('/', "--")))
            .join("snapshots")
            .join(commit)
            .join(filename);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"model").unwrap();
        path
    }

    fn catalog_model(id_prefix: &str) -> &'static ModelDescriptor {
        crate::catalog::CATALOG
            .iter()
            .find(|d| d.id.starts_with(id_prefix))
            .unwrap_or_else(|| panic!("catalog has {id_prefix}"))
    }

    fn hf_source(desc: &ModelDescriptor) -> (&str, &str) {
        match &desc.source {
            ModelSource::HuggingFace { repo_id, revision } => (repo_id, revision),
            _ => panic!("catalog descriptors are HF-sourced"),
        }
    }

    #[test]
    #[ignore = "Voice: the reduced catalog drops the retired models' replacements"]
    fn test_every_retired_model_has_a_downloadable_replacement() {
        // Un remplaçant manquant masquerait en silence une ligne de l'interface de migration.
        let mut registry = HashMap::new();
        ModelManager::seed_catalog_models(&mut registry);
        for retired in RETIRED_ONNX_MODELS {
            let replacement = registry
                .values()
                .find(|info| {
                    matches!(&info.source, ModelSource::HuggingFace { repo_id, .. }
                        if repo_id == retired.replacement_repo)
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{}: replacement {} is not offered",
                        retired.id, retired.replacement_repo
                    )
                });
            assert!(
                !replacement.id.is_empty(),
                "{}: replacement has no id",
                retired.id
            );
        }
    }

    #[test]
    fn test_cache_lookup_prefers_pin_then_main_then_any_snapshot() {
        let cache = TempDir::new().unwrap();
        let repo = "someone/model";
        let revision = "a".repeat(40);
        let old = add_unreferenced_snapshot_file(cache.path(), repo, "unknown", "model.gguf");
        let main = add_cached_model(cache.path(), repo, "main", "model.gguf");
        let pin = add_unreferenced_snapshot_file(cache.path(), repo, &revision, "model.gguf");
        let caches = vec![Cache::new(cache.path().to_path_buf())];

        assert_eq!(
            hf_cached_paths_in(&caches, repo, &revision, "model.gguf"),
            vec![pin.clone(), main.clone(), old.clone()]
        );
        for expected in [pin, main, old] {
            assert_eq!(
                hf_cached_path_in(&caches, repo, &revision, "model.gguf"),
                Some(expected.clone())
            );
            fs::remove_file(expected).unwrap();
        }
        assert!(hf_cached_path_in(&caches, repo, &revision, "model.gguf").is_none());
    }

    #[test]
    fn test_old_q5_is_discovered_and_survives_deleting_all_q8_copies() {
        // Voice : Cohere Transcribe remplace Whisper large-v3 (mêmes quantifications).
        let desc = catalog_model("handy-computer/cohere-transcribe-03-2026-gguf/");
        let (repo, revision) = hf_source(desc);
        let q5 = desc.files.iter().find(|f| f.quant == "Q5_K_M").unwrap();
        let q8 = desc.default_file().unwrap();
        assert_eq!(q8.quant, "Q8_0");

        let cache = TempDir::new().unwrap();
        let legacy = TempDir::new().unwrap();
        let old = add_unreferenced_snapshot_file(cache.path(), repo, "unknown", &q5.filename);
        let caches = vec![
            Cache::new(cache.path().to_path_buf()),
            Cache::new(legacy.path().to_path_buf()),
        ];
        for cache in &caches {
            for rev in [revision, "main", "unknown"] {
                add_unreferenced_snapshot_file(cache.path(), repo, rev, &q8.filename);
            }
        }
        let readme = old.parent().unwrap().join("README.md");
        fs::write(&readme, "unrelated file").unwrap();

        let mut models = HashMap::new();
        ModelManager::seed_catalog_models(&mut models);
        ModelManager::discover_hf_cache_models_in(cache.path(), &mut models);
        let info = &models[&format!("{repo}/{}", q5.filename)];
        assert!(info.is_downloaded);
        assert_eq!(info.name, format!("{} (Q5_K_M)", desc.name));
        assert!(models.contains_key(&desc.id));

        assert!(
            ModelManager::delete_hf_cache_file_in(&caches, repo, revision, &q8.filename).unwrap()
        );
        assert!(hf_cached_paths_in(&caches, repo, revision, &q8.filename).is_empty());
        assert_eq!(
            hf_cached_path_in(&caches, repo, revision, &q5.filename),
            Some(old)
        );
        assert!(readme.exists());
    }

    #[test]
    fn test_effective_language_falls_back_to_canonical_chinese() {
        let languages = vec!["zh-Hant".to_string()];

        assert_eq!(effective_language("auto", &[], &languages, false), "zh");
    }

    #[test]
    fn test_effective_language_falls_back_to_the_one_preferred_language() {
        let languages = vec!["en".to_string(), "es-ES".to_string(), "de".to_string()];
        let spanish = vec!["es".to_string()];
        let several = vec!["es".to_string(), "de".to_string()];
        let unheard = vec!["ja".to_string()];

        // Un modèle à qui il faut dire la langue : la seule langue que parle l'utilisateur.
        assert_eq!(
            effective_language("auto", &spanish, &languages, false),
            "es-ES"
        );
        // Plusieurs langues, ou une que le modèle n'entend pas : repli sur l'anglais.
        assert_eq!(
            effective_language("auto", &several, &languages, false),
            "en"
        );
        assert_eq!(
            effective_language("auto", &unheard, &languages, false),
            "en"
        );
        // Un modèle qui détecte reste en auto ; une intention utilisable l'emporte quand même.
        assert_eq!(
            effective_language("auto", &spanish, &languages, true),
            "auto"
        );
        assert_eq!(effective_language("de", &spanish, &languages, false), "de");
    }

    #[test]
    fn test_effective_language_resolves_bare_intent_to_concrete_locale() {
        // Un modèle qui annonce des locales BCP-47 complètes (ex. Nemotron Streaming) :
        // une intention nue doit se résoudre en code exact attendu par le moteur, au lieu
        // d'être renvoyée sous la forme nue que la table de prompts ne contient peut-être pas.
        let languages = vec![
            "en-US".to_string(),
            "en-GB".to_string(),
            "es-ES".to_string(),
            "zh-CN".to_string(),
            "ja-JP".to_string(),
        ];

        assert_eq!(effective_language("en", &[], &languages, true), "en-US");
        assert_eq!(effective_language("es", &[], &languages, true), "es-ES");
        // `zh`/`ja` n'ont pas d'entrée nue dans la table de ce modèle ; on résout en locale.
        assert_eq!(effective_language("zh", &[], &languages, true), "zh-CN");
        assert_eq!(effective_language("ja", &[], &languages, true), "ja-JP");
        // Une intention non prise en charge reste en détection automatique quand le modèle en est capable.
        assert_eq!(effective_language("fr", &[], &languages, true), "auto");
    }

    #[test]
    fn test_effective_language_preserves_intent_across_model_code_variants() {
        assert_eq!(
            effective_language("no", &[], &["nb".to_string()], true),
            "nb"
        );
        assert_eq!(
            effective_language("nb", &[], &["no".to_string()], true),
            "no"
        );
        assert_eq!(
            effective_language("tl", &[], &["fil".to_string()], true),
            "fil"
        );
        assert_eq!(
            effective_language("fil", &[], &["tl".to_string()], true),
            "tl"
        );
        assert_eq!(
            effective_language("jv", &[], &["jw".to_string()], true),
            "jw"
        );
        assert_eq!(
            effective_language("he", &[], &["iw".to_string()], true),
            "iw"
        );
    }

    #[test]
    fn test_effective_language_prefers_exact_norwegian_code() {
        let languages = vec!["no".to_string(), "nb".to_string()];

        assert_eq!(effective_language("nb", &[], &languages, true), "nb");
        assert_eq!(effective_language("no", &[], &languages, true), "no");
    }

    #[test]
    fn test_canonicalize_supported_languages_collapses_chinese_scripts() {
        let languages = canonicalize_supported_languages(
            vec!["en", "zh", "zh-Hans", "zh-Hant", "yue"]
                .into_iter()
                .map(String::from)
                .collect(),
        );

        assert_eq!(languages, vec!["en", "zh", "yue"]);
    }

    fn build_test_gguf_string_metadata(kvs: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&(kvs.len() as u64).to_le_bytes());
        for (key, value) in kvs {
            push_gguf_str(&mut out, key);
            out.extend_from_slice(&8u32.to_le_bytes()); // Type de valeur chaîne GGUF.
            push_gguf_str(&mut out, value);
        }
        out
    }

    #[test]
    fn test_discover_custom_transcribe_models() {
        let temp_dir = TempDir::new().unwrap();
        let models_dir = temp_dir.path().to_path_buf();

        // Crée des fichiers .bin de test
        let mut custom_file = File::create(models_dir.join("my-custom-model.bin")).unwrap();
        custom_file.write_all(b"fake model data").unwrap();

        let mut another_file = File::create(models_dir.join("whisper_medical_v2.bin")).unwrap();
        another_file.write_all(b"another fake model").unwrap();

        // Modèle GGUF perso (aussi pris en charge par transcribe-cpp)
        let mut gguf_file = File::create(models_dir.join("my-gguf-model.gguf")).unwrap();
        gguf_file
            .write_all(&build_test_gguf_string_metadata(&[(
                "general.name",
                "Friendly GGUF Name",
            )]))
            .unwrap();

        // Crée des fichiers qui doivent être ignorés
        File::create(models_dir.join(".hidden-model.bin")).unwrap(); // Fichier caché
        File::create(models_dir.join("readme.txt")).unwrap(); // Fichier qui n'est pas un modèle
        File::create(models_dir.join("ggml-small.bin")).unwrap(); // Nom de fichier prédéfini
        File::create(models_dir.join("download.bin.partial")).unwrap(); // Téléchargement partiel
        fs::create_dir(models_dir.join("some-directory.bin")).unwrap(); // Dossier

        // Prépare available_models avec un modèle Whisper prédéfini
        let mut models = HashMap::new();
        models.insert(
            "small".to_string(),
            ModelInfo {
                id: "small".to_string(),
                name: "Whisper Small".to_string(),
                description: "Test".to_string(),
                filename: "ggml-small.bin".to_string(),
                source: ModelSource::Url {
                    url: "https://example.com".to_string(),
                    sha256: None,
                },
                size_mb: 100,
                is_downloaded: false,
                is_downloading: false,
                partial_size: 0,
                accuracy_score: 0.5,
                speed_score: 0.5,
                supports_translation: true,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                supports_language_selection: true,
                is_custom: false,
                supports_streaming: false,
                // Ancienne entrée : on préserve le comportement historique « Auto proposé ».
                // (Les GGUF du catalogue et les sondes du disque le dérivent des métadonnées.)
                supports_language_detection: true,
            },
        );

        // Découvre les modèles perso
        ModelManager::discover_custom_transcribe_models(&models_dir, &mut models).unwrap();

        // Doit avoir découvert 2 modèles perso (my-custom-model et whisper_medical_v2)
        assert!(models.contains_key("my-custom-model"));
        assert!(models.contains_key("whisper_medical_v2"));

        // Vérifie les propriétés du modèle perso
        let custom = models.get("my-custom-model").unwrap();
        assert_eq!(custom.name, "My Custom Model");
        assert_eq!(custom.filename, "my-custom-model.bin");
        assert!(matches!(custom.source, ModelSource::Local)); // Les modèles perso n'ont pas de source distante
        assert!(custom.is_downloaded);
        assert!(custom.is_custom);
        assert!(ModelManager::disappears_when_missing(custom));
        assert_eq!(custom.accuracy_score, 0.0);
        assert_eq!(custom.speed_score, 0.0);
        assert!(custom.supported_languages.is_empty());

        // Vérifie le traitement des tirets bas
        let medical = models.get("whisper_medical_v2").unwrap();
        assert_eq!(medical.name, "Whisper Medical V2");

        // Vérifie que les modèles .gguf sont aussi découverts (extension retirée pour l'id)
        assert!(models.contains_key("my-gguf-model"));
        let gguf = models.get("my-gguf-model").unwrap();
        assert_eq!(gguf.filename, "my-gguf-model.gguf");
        assert_eq!(gguf.name, "Friendly GGUF Name");
        assert!(gguf.is_custom);

        // Ne doit PAS avoir découvert les fichiers cachés, non-modèles, prédéfinis, partiels ni les dossiers
        assert!(!models.contains_key(".hidden-model"));
        assert!(!models.contains_key("readme"));
        assert!(!models.contains_key("download.bin"));
        assert!(!models.contains_key("some-directory"));
    }

    #[test]
    fn test_discover_custom_models_empty_dir() {
        let temp_dir = TempDir::new().unwrap();
        let models_dir = temp_dir.path().to_path_buf();

        let mut models = HashMap::new();
        let count_before = models.len();

        ModelManager::discover_custom_transcribe_models(&models_dir, &mut models).unwrap();

        // Aucun nouveau modèle ne doit être ajouté
        assert_eq!(models.len(), count_before);
    }

    #[test]
    #[ignore = "Voice: the catalog names no language detector"]
    fn a_language_detector_in_the_models_dir_is_not_a_custom_model() {
        let temp_dir = TempDir::new().unwrap();
        let detector = crate::catalog::LANGUAGE_DETECTOR.as_ref().unwrap();
        fs::write(temp_dir.path().join(&detector.filename), b"gguf").unwrap();

        let mut models = HashMap::new();
        ModelManager::discover_custom_transcribe_models(temp_dir.path(), &mut models).unwrap();
        assert!(models.is_empty());
    }

    #[test]
    fn test_discover_custom_models_nonexistent_dir() {
        let models_dir = PathBuf::from("/nonexistent/path/that/does/not/exist");

        let mut models = HashMap::new();
        let count_before = models.len();

        // Ne doit pas échouer, juste renvoyer Ok
        let result = ModelManager::discover_custom_transcribe_models(&models_dir, &mut models);
        assert!(result.is_ok());
        assert_eq!(models.len(), count_before);
    }

    #[test]
    fn test_catalog_quant_rendering() {
        let desc = ModelDescriptor {
            id: "org/repo/model-Q8_0.gguf".to_string(),
            source: ModelSource::HuggingFace {
                repo_id: "org/repo".to_string(),
                revision: "main".to_string(),
            },
            name: "Model".to_string(),
            description: "desc".to_string(),
            caps: CapabilityProbe::default(),
            files: vec![
                QuantFile {
                    filename: "model-Q4_K_M.gguf".to_string(),
                    quant: "Q4_K_M".to_string(),
                    size_bytes: 1,
                },
                QuantFile {
                    filename: "model-Q8_0.gguf".to_string(),
                    quant: "Q8_0".to_string(),
                    size_bytes: 2,
                },
            ],
            default_quant: Some("Q8_0".to_string()),
            speed_score: 0.5,
            accuracy_score: 0.5,
            recommended_rank: None,
            recommended: true,
        };
        let status = DiskStatus::default();

        // Quantification par défaut : nom simple, badge intact.
        let default_info = desc.to_model_info(&status);
        assert_eq!(default_info.name, "Model");
        assert!(default_info.is_recommended);

        // Autre quantification : nom suffixé, id propre, pas de badge.
        let alt_info = desc.to_model_info_for_file(&desc.files[0], &status);
        assert_eq!(alt_info.id, "org/repo/model-Q4_K_M.gguf");
        assert_eq!(alt_info.name, "Model (Q4_K_M)");
        assert_eq!(alt_info.filename, "model-Q4_K_M.gguf");
        assert!(!alt_info.is_recommended);
        assert!(!alt_info.is_custom);

        // Les fichiers par défaut du catalogue restent visibles pour un nouveau téléchargement quand leur fichier a disparu.
        assert!(!ModelManager::disappears_when_missing(&default_info));

        let mut selection_models = HashMap::new();
        selection_models.insert(default_info.id.clone(), default_info.clone());
        assert!(!ModelManager::selected_model_is_available(
            &selection_models,
            &default_info.id
        ));
        selection_models
            .get_mut(&default_info.id)
            .unwrap()
            .is_downloaded = true;
        assert!(ModelManager::selected_model_is_available(
            &selection_models,
            &default_info.id
        ));

        // Le fichier par défaut rendu par le chemin par fichier correspond à to_model_info,
        // pour que les entrées initiales et les fichiers par défaut découverts ne puissent jamais diverger.
        let same = desc.to_model_info_for_file(&desc.files[1], &status);
        assert_eq!(same.id, default_info.id);
        assert_eq!(same.name, default_info.name);
        assert_eq!(same.is_recommended, default_info.is_recommended);
    }

    #[test]
    fn test_discover_catalog_alternate_quant_in_models_dir() {
        // Un vrai modèle du catalogue avec plus d'une quantification.
        let desc = crate::catalog::CATALOG
            .iter()
            .find(|d| d.files.len() > 1)
            .expect("catalog offers multi-quant models");
        let default_filename = default_quant_file(&desc.files, desc.default_quant.as_deref())
            .unwrap()
            .filename
            .clone();
        let alt = desc
            .files
            .iter()
            .find(|f| f.filename != default_filename)
            .unwrap();

        let temp_dir = TempDir::new().unwrap();
        // Le contenu n'est jamais sondé pour les fichiers reconnus par le catalogue : des fichiers vides suffisent.
        fs::write(temp_dir.path().join(&alt.filename), b"").unwrap();
        fs::write(temp_dir.path().join(&default_filename), b"").unwrap();

        let mut models = HashMap::new();
        ModelManager::seed_catalog_models(&mut models);
        let seeded = models.len();
        ModelManager::discover_custom_transcribe_models(temp_dir.path(), &mut models).unwrap();

        // L'autre quantification apparaît comme une entrée HF de niveau catalogue…
        let ModelSource::HuggingFace { repo_id, .. } = &desc.source else {
            panic!("catalog descriptors are HF-sourced");
        };
        let alt_id = format!("{}/{}", repo_id, alt.filename);
        let info = models.get(&alt_id).expect("alternate quant discovered");
        assert_eq!(info.name, format!("{} ({})", desc.name, alt.quant));
        assert_eq!(info.description, desc.description);
        assert!(info.is_downloaded);
        assert!(!info.is_custom);
        assert!(matches!(info.source, ModelSource::HuggingFace { .. }));
        assert!(ModelManager::disappears_when_missing(info));

        // …tandis que le fichier de la quantification par défaut se fond dans son entrée initiale : exactement
        // un nouvel id, et aucune entrée perso tirée du nom de fichier, pour aucun des deux fichiers.
        assert_eq!(models.len(), seeded + 1);
        assert!(!models.contains_key(alt.filename.trim_end_matches(".gguf")));
        assert!(!models.contains_key(default_filename.trim_end_matches(".gguf")));
    }

    fn push_gguf_str(out: &mut Vec<u8>, val: &str) {
        out.extend_from_slice(&(val.len() as u64).to_le_bytes());
        out.extend_from_slice(val.as_bytes());
    }

    fn write_synthetic_gguf(path: &Path, arch: &str, languages: &[&str]) {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(&0x4655_4747u32.to_le_bytes()); // magic "GGUF"
        out.extend_from_slice(&3u32.to_le_bytes()); // version
        out.extend_from_slice(&0u64.to_le_bytes()); // tensor_count
        out.extend_from_slice(&2u64.to_le_bytes()); // kv_count
                                                    // general.architecture : string
        push_gguf_str(&mut out, "general.architecture");
        out.extend_from_slice(&8u32.to_le_bytes()); // STRING
        push_gguf_str(&mut out, arch);
        // general.languages : array<string>
        push_gguf_str(&mut out, "general.languages");
        out.extend_from_slice(&9u32.to_le_bytes()); // ARRAY
        out.extend_from_slice(&8u32.to_le_bytes()); // elem STRING
        out.extend_from_slice(&(languages.len() as u64).to_le_bytes());
        for l in languages {
            push_gguf_str(&mut out, l);
        }
        fs::write(path, out).unwrap();
    }

    #[test]
    fn test_discover_hf_cache_keeps_the_cache_folder_casing() {
        // Les ids de dépôt HF sont insensibles à la casse : un autre outil peut donc mettre en cache un
        // dépôt du catalogue sous une autre casse. Sur un système de fichiers sensible à la casse, seule cette
        // casse retrouve le fichier : elle ne doit donc pas prendre celle du catalogue.
        // Voice : un modèle de Voice mis en cache en majuscules au lieu du
        // SenseVoiceSmall amont (mis en cache en minuscules).
        let filename = "cohere-transcribe-03-2026-Q8_0.gguf";
        let folder_repo = "handy-computer/Cohere-Transcribe-03-2026-gguf";
        assert!(crate::catalog::file_in_catalog(
            filename,
            Some("handy-computer/cohere-transcribe-03-2026-gguf")
        )
        .is_some());

        let cache = TempDir::new().unwrap();
        let path = add_cached_model(cache.path(), folder_repo, "main", filename);
        write_synthetic_gguf(&path, "cohere_asr", &["en", "fr"]);

        let mut models = HashMap::new();
        ModelManager::discover_hf_cache_models_in(cache.path(), &mut models);

        let info = models
            .values()
            .find(|m| m.filename == filename)
            .expect("cached file is listed");
        assert!(
            matches!(&info.source, ModelSource::HuggingFace { repo_id, .. } if repo_id == folder_repo),
            "listed under {:?}, not the cache folder's casing",
            info.source
        );
    }

    #[test]
    fn test_discover_hf_cache_models_filters_by_arch() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        // Dépôt ASR : un gguf whisper -> doit être découvert.
        let repo = root.join("models--handy-computer--whisper-test");
        fs::create_dir_all(repo.join("snapshots").join("abc123")).unwrap();
        fs::create_dir_all(repo.join("refs")).unwrap();
        fs::write(repo.join("refs").join("main"), "abc123").unwrap();
        write_synthetic_gguf(
            &repo
                .join("snapshots")
                .join("abc123")
                .join("whisper-q8.gguf"),
            "whisper",
            &["en", "de"],
        );

        // GGUF non ASR (llama) -> doit être ignoré.
        let repo2 = root.join("models--someone--llama-7b");
        fs::create_dir_all(repo2.join("snapshots").join("def456")).unwrap();
        fs::create_dir_all(repo2.join("refs")).unwrap();
        fs::write(repo2.join("refs").join("main"), "def456").unwrap();
        write_synthetic_gguf(
            &repo2.join("snapshots").join("def456").join("llama-q8.gguf"),
            "llama",
            &[],
        );

        let mut models = HashMap::new();
        ModelManager::discover_hf_cache_models_in(root, &mut models);

        let id = "handy-computer/whisper-test/whisper-q8.gguf";
        let m = models.get(id).expect("whisper gguf should be discovered");
        assert!(m.is_downloaded);
        assert!(
            matches!(&m.source, ModelSource::HuggingFace { repo_id, revision }
            if repo_id == "handy-computer/whisper-test" && revision == "abc123")
        );
        assert_eq!(
            m.supported_languages,
            vec!["en".to_string(), "de".to_string()]
        );
        assert!(
            !models.contains_key("someone/llama-7b/llama-q8.gguf"),
            "non-ASR gguf must be ignored"
        );
    }
}
