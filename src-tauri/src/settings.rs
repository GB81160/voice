use log::{debug, warn};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use specta::Type;
use std::collections::HashMap;
use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, Type)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

// Désérialiseur personnalisé qui gère à la fois l'ancien format numérique (1-5) et le nouveau format texte ("trace", "debug", etc.)
impl<'de> Deserialize<'de> for LogLevel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct LogLevelVisitor;

        impl<'de> Visitor<'de> for LogLevelVisitor {
            type Value = LogLevel;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a string or integer representing log level")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<LogLevel, E> {
                match value.to_lowercase().as_str() {
                    "trace" => Ok(LogLevel::Trace),
                    "debug" => Ok(LogLevel::Debug),
                    "info" => Ok(LogLevel::Info),
                    "warn" => Ok(LogLevel::Warn),
                    "error" => Ok(LogLevel::Error),
                    _ => Err(E::unknown_variant(
                        value,
                        &["trace", "debug", "info", "warn", "error"],
                    )),
                }
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<LogLevel, E> {
                match value {
                    1 => Ok(LogLevel::Trace),
                    2 => Ok(LogLevel::Debug),
                    3 => Ok(LogLevel::Info),
                    4 => Ok(LogLevel::Warn),
                    5 => Ok(LogLevel::Error),
                    _ => Err(E::invalid_value(de::Unexpected::Unsigned(value), &"1-5")),
                }
            }
        }

        deserializer.deserialize_any(LogLevelVisitor)
    }
}

impl From<LogLevel> for tauri_plugin_log::LogLevel {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Trace => tauri_plugin_log::LogLevel::Trace,
            LogLevel::Debug => tauri_plugin_log::LogLevel::Debug,
            LogLevel::Info => tauri_plugin_log::LogLevel::Info,
            LogLevel::Warn => tauri_plugin_log::LogLevel::Warn,
            LogLevel::Error => tauri_plugin_log::LogLevel::Error,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Type)]
pub struct ShortcutBinding {
    pub id: String,
    pub name: String,
    pub description: String,
    pub default_binding: String,
    pub current_binding: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type)]
#[serde(rename_all = "lowercase")]
pub enum OverlayPosition {
    Top,
    // `none` est retiré : la visibilité de la barre relève désormais de `OverlayStyle`.
    // L'alias permet aux anciens stores (`"overlay_position": "none"`) de se
    // désérialiser au lieu de faire échouer tout le chargement ; la migration unique de
    // la barre lit la chaîne brute stockée pour retrouver l'ancienne intention
    // « masquée » sous la forme `OverlayStyle::None`.
    #[serde(alias = "none")]
    Bottom,
}

/// Quelle barre d'enregistrement afficher. `Minimal` et `Live` partagent une même
/// base (la pastille) ; `Live` s'agrandit en panneau qui montre le texte de la
/// transcription en direct. `None` masque complètement la barre. Indépendant du
/// fait que le modèle tourne en streaming (cela dépend uniquement de la capacité du modèle).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type)]
#[serde(rename_all = "lowercase")]
pub enum OverlayStyle {
    None,
    Minimal,
    Live,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelUnloadTimeout {
    Never,
    Immediately,
    Min2,
    Min5,
    /// Voice : le PRD décharge les modèles après 10 minutes d'inactivité.
    #[default]
    Min10,
    Min15,
    Hour1,
    Sec15, // Mode débogage uniquement
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum PasteMethod {
    #[default]
    CtrlV,
    Direct,
    None,
    ShiftInsert,
    CtrlShiftV,
    ExternalScript,
}

/// Comment les événements de touche du raccourci de transcription pilotent un enregistrement.
/// Voice : la bascule est le mode par défaut (Ctrl+Win démarre, Ctrl+Win à nouveau arrête).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutActivation {
    /// Appuyer pour démarrer, appuyer de nouveau pour arrêter.
    #[default]
    Toggle,
    /// Maintenir pour enregistrer, relâcher pour arrêter.
    PushToTalk,
    /// Maintenir pour enregistrer et relâcher pour arrêter, ou appuyer brièvement pour
    /// continuer d'enregistrer jusqu'à l'appui suivant. Le choix entre les deux dépend
    /// de la durée pendant laquelle la touche a été maintenue (`hold_threshold_ms`).
    HoldOrToggle,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardHandling {
    #[default]
    DontModify,
    CopyToClipboard,
}

/// Écriture appliquée à la sortie en mandarin et en cantonais. Le traditionnel porte
/// sa région (formes de Taïwan ou de Hong Kong, par exemple 裡/裏) au lieu de la deviner.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChineseScript {
    /// Garde l'écriture produite par le modèle, quelle qu'elle soit.
    #[default]
    AsTranscribed,
    Simplified,
    /// Traditionnel, formes de Taïwan. Lit aussi l'ancien `traditional` (migré au chargement).
    #[serde(alias = "traditional")]
    TraditionalTw,
    /// Traditionnel, dans les formes standard de Hong Kong.
    TraditionalHk,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoSubmitKey {
    #[default]
    Enter,
    CtrlEnter,
    CmdEnter,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type)]
#[serde(rename_all = "snake_case")]
pub enum RecordingRetentionPeriod {
    Never,
    PreserveLimit,
    Days3,
    Weeks2,
    Months3,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardImplementation {
    Tauri,
    #[default]
    KeyboardHook,
    /// Aucun raccourci global intégré : Voice se pilote alors par les options
    /// de la ligne de commande.
    None,
}

impl ModelUnloadTimeout {
    pub fn to_minutes(self) -> Option<u64> {
        match self {
            ModelUnloadTimeout::Never => None,
            ModelUnloadTimeout::Immediately => Some(0), // Cas particulier pour le déchargement immédiat
            ModelUnloadTimeout::Min2 => Some(2),
            ModelUnloadTimeout::Min5 => Some(5),
            ModelUnloadTimeout::Min10 => Some(10),
            ModelUnloadTimeout::Min15 => Some(15),
            ModelUnloadTimeout::Hour1 => Some(60),
            ModelUnloadTimeout::Sec15 => Some(0), // Cas particulier pour le débogage, traité à part
        }
    }

    pub fn to_seconds(self) -> Option<u64> {
        match self {
            ModelUnloadTimeout::Never => None,
            ModelUnloadTimeout::Immediately => Some(0), // Cas particulier pour le déchargement immédiat
            ModelUnloadTimeout::Sec15 => Some(15),
            _ => self.to_minutes().map(|m| m * 60),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type)]
#[serde(rename_all = "snake_case")]
pub enum SoundTheme {
    Marimba,
    Pop,
    Custom,
}

impl SoundTheme {
    fn as_str(&self) -> &'static str {
        match self {
            SoundTheme::Marimba => "marimba",
            SoundTheme::Pop => "pop",
            SoundTheme::Custom => "custom",
        }
    }

    pub fn to_start_path(self) -> String {
        format!("resources/{}_start.wav", self.as_str())
    }

    pub fn to_stop_path(self) -> String {
        format!("resources/{}_stop.wav", self.as_str())
    }
}

/// Mode d'apparence de l'interface. `System` suit le `prefers-color-scheme` du système ;
/// `Light` et `Dark` imposent l'une des deux palettes livrées avec Voice.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum TranscribeAcceleratorSetting {
    #[default]
    Auto,
    Cpu,
    Gpu,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum VadBackend {
    #[default]
    Silero,
    Earshot,
}

/// Quand le détecteur de langue parlée de Voice choisit la langue pour Auto.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type, Default)]
#[serde(rename_all = "snake_case")]
pub enum LanguageDetectionMode {
    /// Seulement pour les modèles qui ne savent pas détecter la langue eux-mêmes.
    #[default]
    WhenNeeded,
    /// Pour tous les modèles sauf ceux en streaming, limité aux langues que parle
    /// la personne.
    Always,
}

/* utile aussi pour composer le JSON initial du store ------------------ */
/// Le `serde(default)` au niveau du conteneur (appuyé sur l'impl `Default` ci-dessous)
/// garantit que chaque champ, y compris ceux ajoutés plus tard, retombe sur sa valeur
/// de `get_default_settings()` quand il manque dans un objet de réglages stocké : un
/// store partiel ne peut donc jamais faire échouer tout le chargement (#1619).
/// Les valeurs par défaut au niveau des champs, ci-dessous, priment quand elles existent.
#[derive(Serialize, Deserialize, Debug, Clone, Type)]
#[serde(default)]
pub struct AppSettings {
    /// Marqueur interne du schéma des réglages, pour les migrations uniques. Les
    /// nouvelles installations démarrent à la version actuelle ; les stores existants
    /// sans cette clé sont traités comme version 0 et migrés vers l'avant.
    #[serde(default = "default_settings_schema_version")]
    pub settings_schema_version: u32,
    /// Vide par défaut sur les stores partiels ; le chemin de chargement fusionne les
    /// raccourcis par défaut pour toute clé manquante avant d'utiliser les réglages.
    #[serde(default)]
    pub bindings: HashMap<String, ShortcutBinding>,
    /// Remplace le booléen `push_to_talk` d'avant 0.10 ; les stores sans cette clé sont
    /// migrés à partir de lui dans `apply_settings_migrations`.
    #[serde(default)]
    pub shortcut_activation: ShortcutActivation,
    /// Maintien ou bascule uniquement : un appui maintenu au moins aussi longtemps est
    /// un appui-pour-parler, tout appui plus court verrouille l'enregistrement.
    #[serde(default = "default_hold_threshold_ms")]
    pub hold_threshold_ms: u64,
    #[serde(default)]
    pub audio_feedback: bool,
    #[serde(default = "default_audio_feedback_volume")]
    pub audio_feedback_volume: f32,
    #[serde(default = "default_sound_theme")]
    pub sound_theme: SoundTheme,
    #[serde(default = "default_start_hidden")]
    pub start_hidden: bool,
    #[serde(default = "default_autostart_enabled")]
    pub autostart_enabled: bool,
    #[serde(default = "default_update_checks_enabled")]
    pub update_checks_enabled: bool,
    #[serde(default = "default_show_whats_new_on_update")]
    pub show_whats_new_on_update: bool,
    /// La version de l'app dont l'utilisateur a déjà vu les nouveautés. Les nouvelles
    /// installations prennent par défaut la version actuelle (rien n'est « nouveau »
    /// pour elles). Les utilisateurs existants qui mettent à jour depuis une version
    /// antérieure à cette clé sont remis à vide par la migration, pour voir les notes
    /// de la version actuelle. Voir `apply_settings_migrations`.
    #[serde(default = "default_whats_new_last_seen_version")]
    pub whats_new_last_seen_version: String,
    #[serde(default = "default_model")]
    pub selected_model: String,
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default = "default_always_on_microphone")]
    pub always_on_microphone: bool,
    #[serde(default)]
    pub selected_microphone: Option<String>,
    /// Quel canal d'entrée utiliser sur le micro choisi.
    /// None signifie « moyenne de tous les canaux » (comportement d'origine).
    #[serde(default)]
    pub selected_channel: Option<u16>,
    #[serde(default)]
    pub selected_output_device: Option<String>,
    #[serde(default = "default_translate_to_english")]
    pub translate_to_english: bool,
    #[serde(default = "default_selected_language")]
    pub selected_language: String,
    /// Toutes les langues dans lesquelles la personne dicte (codes, par exemple
    /// ["en", "zh"]), choisies au premier lancement. Vide jusque-là.
    #[serde(default)]
    pub spoken_languages: Vec<String>,
    #[serde(default = "default_overlay_position")]
    pub overlay_position: OverlayPosition,
    #[serde(default = "default_debug_mode")]
    pub debug_mode: bool,
    #[serde(default = "default_log_level")]
    pub log_level: LogLevel,
    #[serde(default)]
    pub custom_words: Vec<String>,
    #[serde(default)]
    pub model_unload_timeout: ModelUnloadTimeout,
    #[serde(default = "default_word_correction_threshold")]
    pub word_correction_threshold: f64,
    #[serde(default = "default_history_limit")]
    pub history_limit: usize,
    #[serde(default = "default_recording_retention_period")]
    pub recording_retention_period: RecordingRetentionPeriod,
    #[serde(default)]
    pub paste_method: PasteMethod,
    #[serde(default)]
    pub clipboard_handling: ClipboardHandling,
    #[serde(default = "default_auto_submit")]
    pub auto_submit: bool,
    #[serde(default)]
    pub auto_submit_key: AutoSubmitKey,
    /// Voice : n'est plus lu par la dictée (le nettoyage suit le niveau réglé dans
    /// Style) ; gardé pour le code hérité de saisie sécurisée.
    #[serde(default = "default_post_process_enabled")]
    pub post_process_enabled: bool,
    /// Voice : LLM local utilisé pour le nettoyage et le mode Commande
    /// (`voice::llm::catalog`). Le niveau de nettoyage est dans le magasin de Voice.
    #[serde(default = "default_llm_model")]
    pub llm_model: String,
    /// Voice : la barre au repos reste à l'écran entre les dictées.
    #[serde(default = "default_overlay_always_visible")]
    pub overlay_always_visible: bool,
    /// Voice : Ctrl+Win+Shift lance le mode Commande.
    #[serde(default = "default_command_mode_enabled")]
    pub command_mode_enabled: bool,
    /// Voice : la barre est exclue des captures et partages d'écran
    /// (WDA_EXCLUDEFROMCAPTURE).
    #[serde(default = "default_bar_hidden_in_screen_share")]
    pub bar_hidden_in_screen_share: bool,
    /// Voice : une dictée qui se termine par « appuie sur Entrée » appuie sur Entrée.
    #[serde(default)]
    pub press_enter_command: bool,
    /// Voice : après un collage, un mot que l'utilisateur corrige dans le champ dans
    /// les 30 s est proposé pour le dictionnaire (`voice::learning`).
    #[serde(default = "default_learn_from_corrections")]
    pub learn_from_corrections: bool,
    /// Voice : migrations uniques des valeurs par défaut propres à Voice. Les stores
    /// écrits avant elles se lisent comme 0 (la valeur par défaut du champ, pas celle
    /// du conteneur).
    #[serde(default)]
    pub voice_settings_version: u32,
    #[serde(default)]
    pub mute_while_recording: bool,
    #[serde(default)]
    pub append_trailing_space: bool,
    #[serde(default = "default_app_language")]
    pub app_language: String,
    #[serde(default = "default_theme")]
    pub theme: Theme,
    #[serde(default)]
    pub experimental_enabled: bool,
    #[serde(default)]
    pub lazy_stream_close: bool,
    #[serde(default)]
    pub keyboard_implementation: KeyboardImplementation,
    #[serde(default = "default_show_tray_icon")]
    pub show_tray_icon: bool,
    #[serde(default = "default_paste_delay_ms")]
    pub paste_delay_ms: u64,
    #[serde(default = "default_paste_delay_after_ms")]
    pub paste_delay_after_ms: u64,
    /// Collage séquencé par accusé de réception (« bêta », derrière un réglage de
    /// débogage) : restaure le presse-papiers seulement après que l'app cible a
    /// réellement lu la transcription, au lieu d'un délai fixe. Voir `paste_tx`.
    #[serde(default)]
    pub reliable_paste: bool,
    #[serde(default)]
    pub external_script_path: Option<String>,
    #[serde(default = "default_filler_word_removal_enabled")]
    pub filler_word_removal_enabled: bool,
    #[serde(default)]
    pub custom_filler_words: Option<Vec<String>>,
    /// Les nouvelles installations prennent par défaut la locale du système ; les stores
    /// existants sont migrés dans `apply_settings_migrations`.
    #[serde(default)]
    pub chinese_script: ChineseScript,
    #[serde(default)]
    pub transcribe_accelerator: TranscribeAcceleratorSetting,
    /// Sélecteur de périphérique transcribe.cpp stable. Dérivé du `device_id` du
    /// backend quand il existe (ou de son nom pour des backends comme Metal), jamais
    /// de l'indice du registre de périphériques propre au processus.
    #[serde(
        default = "default_transcribe_gpu_device",
        deserialize_with = "deserialize_transcribe_gpu_device"
    )]
    pub transcribe_gpu_device: Option<String>,
    #[serde(default)]
    pub extra_recording_buffer_ms: u64,
    #[serde(default = "default_vad_enabled")]
    pub vad_enabled: bool,
    /// Implémentation expérimentale du détecteur. Silero reste la valeur par défaut stable.
    #[serde(default)]
    pub vad_backend: VadBackend,
    /// Décode les longs audios en morceaux coupés aux pauses, pour les modèles dont la
    /// précision se dégrade sur un audio long. Indépendant de `vad_enabled`, qui décide
    /// seulement si le silence est retiré des enregistrements.
    #[serde(default = "default_long_form_chunking")]
    pub long_form_chunking: bool,
    #[serde(default)]
    pub language_detection: LanguageDetectionMode,
    /// Secondes de parole qu'entend le détecteur de langue (débogage). Lu via
    /// [`AppSettings::language_detection_window_samples`], qui la borne.
    #[serde(default = "default_language_detection_window_secs")]
    pub language_detection_window_secs: u32,
    /// Quelle barre d'enregistrement afficher : None / Minimal / Live. Le mode streaming
    /// n'en dépend pas : il suit la capacité du modèle. Migré depuis l'ancien
    /// `overlay_position` (position `none` → style `None`).
    #[serde(default = "default_overlay_style")]
    pub overlay_style: OverlayStyle,
}

fn default_model() -> String {
    "".to_string()
}

const CURRENT_SETTINGS_SCHEMA_VERSION: u32 = 3;

fn default_settings_schema_version() -> u32 {
    CURRENT_SETTINGS_SCHEMA_VERSION
}

fn default_hold_threshold_ms() -> u64 {
    300
}

fn default_always_on_microphone() -> bool {
    false
}

fn default_translate_to_english() -> bool {
    false
}

fn default_start_hidden() -> bool {
    false
}

fn default_autostart_enabled() -> bool {
    false
}

fn default_update_checks_enabled() -> bool {
    // Voice : pas de vérification de mise à jour (le plugin de mise à jour est retiré).
    false
}

fn default_show_whats_new_on_update() -> bool {
    true
}

fn default_whats_new_last_seen_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

fn default_selected_language() -> String {
    crate::voice::policy::FORCED_LANGUAGE.to_string()
}

fn default_overlay_position() -> OverlayPosition {
    // La position ne compte que si la barre est affichée, ce que règle
    // `overlay_style`.
    OverlayPosition::Bottom
}

fn default_overlay_style() -> OverlayStyle {
    OverlayStyle::Live
}

fn default_vad_enabled() -> bool {
    true
}

fn default_long_form_chunking() -> bool {
    true
}

fn default_language_detection_window_secs() -> u32 {
    5
}

fn default_filler_word_removal_enabled() -> bool {
    true
}

fn default_chinese_script() -> ChineseScript {
    crate::system_languages::suggested_chinese_script(
        crate::system_languages::system_languages()
            .iter()
            .map(String::as_str),
    )
    .unwrap_or_default()
}

fn default_debug_mode() -> bool {
    false
}

fn default_log_level() -> LogLevel {
    LogLevel::Debug
}

fn default_word_correction_threshold() -> f64 {
    0.18
}

fn default_paste_delay_ms() -> u64 {
    60
}

fn default_paste_delay_after_ms() -> u64 {
    60
}

fn default_auto_submit() -> bool {
    false
}

fn default_history_limit() -> usize {
    5
}

fn default_recording_retention_period() -> RecordingRetentionPeriod {
    RecordingRetentionPeriod::PreserveLimit
}

fn default_audio_feedback_volume() -> f32 {
    1.0
}

fn default_sound_theme() -> SoundTheme {
    SoundTheme::Marimba
}

fn default_theme() -> Theme {
    Theme::System
}

fn default_post_process_enabled() -> bool {
    false
}

// Voice : l'interface est en français quelle que soit la locale du système (`voice::policy`).
fn default_app_language() -> String {
    crate::voice::policy::INTERFACE_LANGUAGE.to_string()
}

fn default_show_tray_icon() -> bool {
    true
}

fn default_transcribe_gpu_device() -> Option<String> {
    None // sélection automatique du périphérique
}

/// Accepte l'indice entier du registre de l'époque 0.1 le temps que la migration
/// du schéma l'efface. Les indices de périphérique sont propres au processus dans
/// transcribe.cpp 0.2 et ne doivent jamais être conservés d'un lancement à l'autre.
fn deserialize_transcribe_gpu_device<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<serde_json::Value>::deserialize(deserializer)? {
        None => Ok(None),
        Some(serde_json::Value::String(value)) => Ok(Some(value)),
        Some(serde_json::Value::Number(_)) => Ok(None),
        Some(_) => Err(de::Error::custom(
            "transcribe GPU device must be a string, integer, or null",
        )),
    }
}

/// Voice : version des valeurs par défaut propres à Voice ; voir `apply_voice_migrations`.
pub const CURRENT_VOICE_SETTINGS_VERSION: u32 = 2;

fn default_learn_from_corrections() -> bool {
    true
}

fn default_llm_model() -> String {
    crate::voice::llm::catalog::DEFAULT_LLM_MODEL_ID.to_string()
}

fn default_overlay_always_visible() -> bool {
    true
}

fn default_command_mode_enabled() -> bool {
    true
}

fn default_bar_hidden_in_screen_share() -> bool {
    true
}

/// Voice : amène une seule fois aux valeurs par défaut de Voice un store écrit par
/// une version antérieure de Voice (ou par l'app amont), une version à la fois.
///
/// - Version 1 : Ctrl+Win est en maintien ou bascule (un appui court verrouille
///   l'enregistrement, un appui long est un appui-pour-parler) à 300 ms.
/// - Version 2 : les modèles se déchargent après 10 minutes (PRD) au lieu des
///   5 de l'amont, l'ancien raccourci « transcribe with post-process » est retiré
///   et les raccourcis prennent leurs noms français.
fn apply_voice_migrations(settings: &mut AppSettings) -> bool {
    let from = settings.voice_settings_version;
    if from >= CURRENT_VOICE_SETTINGS_VERSION {
        return false;
    }
    if from < 1 {
        settings.shortcut_activation = ShortcutActivation::HoldOrToggle;
        settings.hold_threshold_ms = default_hold_threshold_ms();
    }
    if from < 2 {
        // Min5 était la valeur par défaut amont : un Min5 stocké est donc presque toujours
        // la valeur par défaut plutôt qu'un choix ; toute autre valeur a été choisie.
        if settings.model_unload_timeout == ModelUnloadTimeout::Min5 {
            settings.model_unload_timeout = ModelUnloadTimeout::Min10;
        }
        crate::voice::shortcuts::migrate_bindings(&mut settings.bindings);
    }
    settings.voice_settings_version = CURRENT_VOICE_SETTINGS_VERSION;
    true
}

pub const SETTINGS_STORE_PATH: &str = "settings_store.json";

pub fn get_default_settings() -> AppSettings {
    let default_shortcut = crate::voice::shortcuts::TRANSCRIBE;

    let mut bindings = HashMap::new();
    bindings.insert(
        "transcribe".to_string(),
        ShortcutBinding {
            id: "transcribe".to_string(),
            name: crate::voice::shortcuts::TRANSCRIBE_NAME.to_string(),
            description: crate::voice::shortcuts::TRANSCRIBE_DESCRIPTION.to_string(),
            default_binding: default_shortcut.to_string(),
            current_binding: default_shortcut.to_string(),
        },
    );
    // Voice : le mode Commande partage l'accord de dictée plus Shift (fusionnés
    // dans le coordinateur, voir `voice::hotkey`).
    bindings.insert(
        crate::voice::hotkey::COMMAND_BINDING.to_string(),
        ShortcutBinding {
            id: crate::voice::hotkey::COMMAND_BINDING.to_string(),
            name: crate::voice::shortcuts::COMMAND_MODE_NAME.to_string(),
            description: crate::voice::shortcuts::COMMAND_MODE_DESCRIPTION.to_string(),
            default_binding: crate::voice::shortcuts::COMMAND_MODE.to_string(),
            current_binding: crate::voice::shortcuts::COMMAND_MODE.to_string(),
        },
    );
    bindings.insert(
        "cancel".to_string(),
        ShortcutBinding {
            id: "cancel".to_string(),
            name: crate::voice::shortcuts::CANCEL_NAME.to_string(),
            description: crate::voice::shortcuts::CANCEL_DESCRIPTION.to_string(),
            default_binding: crate::voice::shortcuts::CANCEL.to_string(),
            current_binding: crate::voice::shortcuts::CANCEL.to_string(),
        },
    );

    AppSettings {
        settings_schema_version: default_settings_schema_version(),
        bindings,
        shortcut_activation: ShortcutActivation::HoldOrToggle,
        hold_threshold_ms: default_hold_threshold_ms(),
        audio_feedback: false,
        audio_feedback_volume: default_audio_feedback_volume(),
        sound_theme: default_sound_theme(),
        start_hidden: default_start_hidden(),
        autostart_enabled: default_autostart_enabled(),
        update_checks_enabled: default_update_checks_enabled(),
        show_whats_new_on_update: default_show_whats_new_on_update(),
        whats_new_last_seen_version: default_whats_new_last_seen_version(),
        selected_model: "".to_string(),
        onboarding_completed: false,
        always_on_microphone: false,
        spoken_languages: vec![crate::voice::policy::FORCED_LANGUAGE.to_string()],
        selected_microphone: None,
        selected_channel: None,
        selected_output_device: None,
        translate_to_english: false,
        selected_language: default_selected_language(),
        overlay_position: default_overlay_position(),
        debug_mode: false,
        log_level: default_log_level(),
        custom_words: Vec::new(),
        model_unload_timeout: ModelUnloadTimeout::default(),
        word_correction_threshold: default_word_correction_threshold(),
        history_limit: default_history_limit(),
        recording_retention_period: default_recording_retention_period(),
        paste_method: PasteMethod::default(),
        clipboard_handling: ClipboardHandling::default(),
        auto_submit: default_auto_submit(),
        auto_submit_key: AutoSubmitKey::default(),
        post_process_enabled: default_post_process_enabled(),
        llm_model: default_llm_model(),
        overlay_always_visible: default_overlay_always_visible(),
        command_mode_enabled: default_command_mode_enabled(),
        bar_hidden_in_screen_share: default_bar_hidden_in_screen_share(),
        press_enter_command: false,
        learn_from_corrections: default_learn_from_corrections(),
        voice_settings_version: CURRENT_VOICE_SETTINGS_VERSION,
        mute_while_recording: false,
        append_trailing_space: false,
        app_language: default_app_language(),
        theme: default_theme(),
        experimental_enabled: false,
        lazy_stream_close: false,
        keyboard_implementation: KeyboardImplementation::default(),
        show_tray_icon: default_show_tray_icon(),
        paste_delay_ms: default_paste_delay_ms(),
        paste_delay_after_ms: default_paste_delay_after_ms(),
        reliable_paste: false,
        external_script_path: None,
        filler_word_removal_enabled: default_filler_word_removal_enabled(),
        custom_filler_words: None,
        chinese_script: default_chinese_script(),
        transcribe_accelerator: TranscribeAcceleratorSetting::default(),
        transcribe_gpu_device: default_transcribe_gpu_device(),
        extra_recording_buffer_ms: 0,
        vad_enabled: default_vad_enabled(),
        vad_backend: VadBackend::default(),
        long_form_chunking: default_long_form_chunking(),
        language_detection: LanguageDetectionMode::default(),
        language_detection_window_secs: default_language_detection_window_secs(),
        overlay_style: default_overlay_style(),
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        get_default_settings()
    }
}

/// Bornes de la fenêtre du détecteur de langue : sous 2 s, il devine, et il n'évalue
/// que les 30 premières secondes de ce qu'on lui donne.
pub const LANGUAGE_DETECTION_WINDOW_SECS: std::ops::RangeInclusive<u32> = 2..=30;

impl AppSettings {
    /// Échantillons (16 kHz) de parole qu'entend le détecteur de langue.
    pub fn language_detection_window_samples(&self) -> usize {
        let (min, max) = LANGUAGE_DETECTION_WINDOW_SECS.into_inner();
        self.language_detection_window_secs.clamp(min, max) as usize * 16_000
    }
}

/// Point d'entrée au démarrage. Même comportement charger-ou-créer, récupérer et
/// migrer que `get_settings` ; gardé comme alias nommé pour la clarté des appels,
/// avec en plus un affichage de débogage unique des réglages chargés.
pub fn load_or_create_app_settings(app: &AppHandle) -> AppSettings {
    let settings = get_settings(app);
    debug!("Loaded settings: {:?}", settings);
    settings
}

pub fn get_settings(app: &AppHandle) -> AppSettings {
    let store = app
        .store(crate::portable::store_path(SETTINGS_STORE_PATH))
        .expect("Failed to initialize store");

    // Les lectures des réglages enregistrent aussi les migrations uniques. Les fonctions
    // de migration sont idempotentes, donc tout converge après la première lecture d'un
    // ancien store.
    let mut settings = if let Some(settings_value) = store.get("settings") {
        let (mut settings, mut updated) =
            match serde_json::from_value::<AppSettings>(settings_value.clone()) {
                Ok(settings) => (settings, false),
                Err(e) => {
                    warn!("Failed to parse stored settings ({e}); salvaging valid fields");
                    (salvage_settings(&settings_value), true)
                }
            };

        if apply_settings_migrations(&mut settings, &settings_value) {
            updated = true;
        }
        if apply_voice_migrations(&mut settings) {
            updated = true;
        }

        // Fusionne les raccourcis ajoutés depuis l'écriture de ce store.
        for (key, value) in get_default_settings().bindings {
            if let std::collections::hash_map::Entry::Vacant(entry) = settings.bindings.entry(key) {
                debug!("Adding missing binding: {}", entry.key());
                entry.insert(value);
                updated = true;
            }
        }

        if updated {
            store.set("settings", serde_json::to_value(&settings).unwrap());
        }

        settings
    } else {
        let default_settings = get_default_settings();
        store.set("settings", serde_json::to_value(&default_settings).unwrap());
        default_settings
    };

    // Voice : français uniquement, pas de vérification de mise à jour, quoi qu'il y ait dans le store.
    if crate::voice::policy::enforce(&mut settings) {
        match serde_json::to_value(&settings) {
            Ok(value) => store.set("settings", value),
            Err(e) => warn!("Failed to persist Voice's enforced settings: {e}"),
        }
    }

    settings
}

/// Reconstruit les réglages à partir d'une valeur du store qui n'a pas pu être
/// désérialisée d'un bloc. Chaque champ stocké valide individuellement est gardé ;
/// seules les valeurs cassées (par exemple une variante d'enum écrite par une
/// version plus récente ou plus ancienne) retombent sur leur valeur par défaut. Un
/// seul champ invalide ne peut donc jamais réinitialiser le reste de la
/// configuration de l'utilisateur (#1619).
fn salvage_settings(stored: &serde_json::Value) -> AppSettings {
    let Some(stored_map) = stored.as_object() else {
        warn!("Stored settings are not a JSON object; falling back to defaults");
        return get_default_settings();
    };

    let mut merged = serde_json::to_value(get_default_settings())
        .expect("default settings serialize to a JSON object");

    for (key, value) in stored_map {
        let previous = merged
            .as_object_mut()
            .expect("merged settings stay an object")
            .insert(key.clone(), value.clone());
        if serde_json::from_value::<AppSettings>(merged.clone()).is_err() {
            // Journalise seulement la clé : les valeurs peuvent contenir des secrets (par exemple des clés d'API).
            warn!("Dropping invalid settings field '{key}', keeping its default");
            let map = merged
                .as_object_mut()
                .expect("merged settings stay an object");
            match previous {
                Some(previous) => map.insert(key.clone(), previous),
                None => map.remove(key),
            };
        }
    }

    serde_json::from_value(merged).unwrap_or_else(|e| {
        warn!("Failed to reassemble salvaged settings ({e}); falling back to defaults");
        get_default_settings()
    })
}

fn apply_settings_migrations(
    settings: &mut AppSettings,
    settings_value: &serde_json::Value,
) -> bool {
    let mut updated = false;

    // Migration unique du premier lancement : les utilisateurs qui ont un modèle choisi
    // explicitement ont déjà passé l'étape du choix du modèle. Ceux qui ont seulement
    // des fichiers compatibles sur le disque doivent quand même voir le premier lancement.
    if settings_value.get("onboarding_completed").is_none() {
        settings.onboarding_completed = !settings.selected_model.is_empty();
        updated = true;
    }

    // Migration unique des nouveautés : les migrations ne tournent que sur un store
    // existant (les nouvelles installations inscrivent la version actuelle via
    // get_default_settings). Une clé absente ici signifie un utilisateur qui met à jour
    // depuis une version antérieure à cette clé : on la vide pour qu'il voie les
    // nouveautés de la version actuelle, sur le modèle de la décision explicite
    // « premier lancement ou mise à jour » de la migration du premier lancement.
    if settings_value.get("whats_new_last_seen_version").is_none() {
        settings.whats_new_last_seen_version = String::new();
        updated = true;
    }

    // Migration unique de l'activation du raccourci (seulement tant que la nouvelle clé
    // est absente) : l'ancien booléen `push_to_talk` correspond aux deux anciens modes,
    // pour que les utilisateurs qui mettent à jour gardent exactement le comportement
    // qu'ils avaient. Seules les nouvelles installations reçoivent le maintien ou bascule par défaut.
    if settings_value.get("shortcut_activation").is_none() {
        if let Some(push_to_talk) = settings_value.get("push_to_talk").and_then(|v| v.as_bool()) {
            settings.shortcut_activation = if push_to_talk {
                ShortcutActivation::PushToTalk
            } else {
                ShortcutActivation::Toggle
            };
            updated = true;
        }
    }

    // Remplissage unique des langues parlées pour les utilisateurs passés par le premier
    // lancement avant que la question soit posée. L'estimation inclut toujours l'anglais,
    // donc elle ne décide jamais d'une transcription (`effective_language` n'utilise
    // qu'une langue seule). Doit tourner avant les migrations d'écriture chinoise : elle
    // lit `zh-Hans`/`zh-Hant`, et elles la lisent.
    if settings.onboarding_completed && settings.spoken_languages.is_empty() {
        settings.spoken_languages = guessed_spoken_languages(settings, settings_value);
        updated = true;
    }

    // Migration unique de l'écriture chinoise : l'écriture se choisissait auparavant par
    // les intentions de langue `zh-Hans`/`zh-Hant`. On les sépare en langue de
    // reconnaissance et réglage d'écriture ; tout autre utilisateur qui met à jour garde
    // la sortie non convertie qu'il avait. Seules les nouvelles installations reçoivent
    // la valeur par défaut tirée de la locale.
    if settings_value.get("chinese_script").is_none() {
        settings.chinese_script = match settings.selected_language.as_str() {
            "zh-Hans" => ChineseScript::Simplified,
            "zh-Hant" => ChineseScript::TraditionalTw,
            _ => ChineseScript::AsTranscribed,
        };
        if settings.chinese_script != ChineseScript::AsTranscribed {
            settings.selected_language = "zh".to_string();
        }
        updated = true;
    }

    // Séparation unique du traditionnel : `traditional` prenait ses formes régionales
    // selon ce qui était parlé (celles de Hong Kong pour le cantonais, celles de Taïwan
    // pour le mandarin). On garde celles de Hong Kong pour les personnes qui parlent
    // cantonais ou dont la première langue chinoise traditionnelle du système est celle
    // de Hong Kong ou de Macao. Les personnes qui dictaient dans les deux reçoivent
    // désormais les formes d'une seule région pour les deux.
    if settings_value
        .get("chinese_script")
        .and_then(|v| v.as_str())
        == Some("traditional")
    {
        let hong_kong = settings.spoken_languages.iter().any(|l| l == "yue")
            || os_languages().iter().find_map(|tag| {
                match crate::chinese_script::chinese_script_for_locale(tag) {
                    Some(s @ (ChineseScript::TraditionalTw | ChineseScript::TraditionalHk)) => {
                        Some(s)
                    }
                    _ => None,
                }
            }) == Some(ChineseScript::TraditionalHk);
        settings.chinese_script = if hong_kong {
            ChineseScript::TraditionalHk
        } else {
            ChineseScript::TraditionalTw
        };
        updated = true;
    }

    let stored_schema_version = settings_value
        .get("settings_schema_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if stored_schema_version < 1 {
        // Avant le schéma 1, c'était un ordinal de l'interface. On conserve la migration de
        // sécurité d'origine : une sélection positive était ambiguë même en 0.1.
        let had_positive_legacy_selection = settings_value
            .get("transcribe_gpu_device")
            .and_then(|value| value.as_i64())
            .is_some_and(|value| value > 0);
        if had_positive_legacy_selection {
            settings.transcribe_accelerator = TranscribeAcceleratorSetting::Auto;
        }
    }
    if stored_schema_version < 2 {
        // transcribe.cpp 0.2 a remplacé les indices entiers du registre par des handles
        // opaques propres au processus. On efface une fois chaque ancien indice.
        settings.transcribe_gpu_device = default_transcribe_gpu_device();
        settings.settings_schema_version = CURRENT_SETTINGS_SCHEMA_VERSION;
        updated = true;
    }
    if stored_schema_version < 3 {
        // Version 3 ne changeait qu'un réglage propre à Linux.
        settings.settings_schema_version = CURRENT_SETTINGS_SCHEMA_VERSION;
        updated = true;
    }

    // Le choix générique « GPU » a été retiré au profit d'Auto ou d'un périphérique
    // précis. On normalise les réglages créés par les builds qui exposaient cette option
    // éphémère.
    if settings.transcribe_accelerator == TranscribeAcceleratorSetting::Gpu
        && settings.transcribe_gpu_device.is_none()
    {
        settings.transcribe_accelerator = TranscribeAcceleratorSetting::Auto;
        updated = true;
    }

    // Migration unique de la barre (seulement tant que la nouvelle clé est absente) :
    // l'ancien overlay_position `none` voulait dire « masquer la barre » →
    // OverlayStyle::None ; toute autre position la rendait visible → Live. L'enum de
    // position n'a plus de variante `none` (l'ancien "none" se désérialise en Bottom
    // via un alias serde), on lit donc la chaîne brute stockée pour retrouver
    // l'ancienne intention.
    if settings_value.get("overlay_style").is_none() {
        let was_hidden = settings_value
            .get("overlay_position")
            .and_then(|v| v.as_str())
            == Some("none");
        settings.overlay_style = if was_hidden {
            OverlayStyle::None
        } else {
            OverlayStyle::Live
        };
        updated = true;
    }

    updated
}

/// Langues parlées probables d'après les réglages existants et le système ; inclut toujours l'anglais.
fn guessed_spoken_languages(
    settings: &AppSettings,
    settings_value: &serde_json::Value,
) -> Vec<String> {
    // Lit la valeur stockée : une clé absente peut contenir la valeur par défaut de la locale, pas un choix.
    let picked_script = settings_value
        .get("chinese_script")
        .and_then(|v| v.as_str())
        .is_some_and(|script| script != "as_transcribed");
    let intent = settings.selected_language.as_str();
    // Une écriture indique le chinois, sauf si la langue choisie l'indique déjà.
    let picked_chinese = crate::chinese_script::chinese_script_for_locale(intent).is_some();
    let tags = [
        (intent != "auto").then_some(intent),
        (picked_script && !picked_chinese).then_some("zh"),
        Some(settings.app_language.as_str()),
    ]
    .into_iter()
    .flatten()
    .chain(os_languages().iter().map(String::as_str));
    crate::system_languages::suggested_languages(tags)
}

/// Les langues du système ; vide sous test pour que les migrations soient déterministes.
fn os_languages() -> &'static [String] {
    if cfg!(test) {
        &[]
    } else {
        crate::system_languages::system_languages()
    }
}

/// Les recherches de mise à jour sont toujours désactivées : Voice n'embarque
/// pas de module de mise à jour (aucun appel réseau à l'exécution), sans
/// toucher au réglage enregistré.
pub fn update_checks_forced_disabled() -> bool {
    true
}

/// État effectif des mises à jour : la préférence stockée de l'utilisateur, forcée à
/// `false` tant que les mises à jour sont désactivées d'office. Les appelants qui
/// décident de vérifier réellement les mises à jour doivent utiliser ceci plutôt que
/// lire `update_checks_enabled` directement, pour que l'état désactivé d'office ne
/// fuie jamais dans le réglage enregistré.
pub fn update_checks_effectively_enabled(settings: &AppSettings) -> bool {
    settings.update_checks_enabled && !update_checks_forced_disabled()
}

pub fn write_settings(app: &AppHandle, settings: AppSettings) {
    let store = app
        .store(crate::portable::store_path(SETTINGS_STORE_PATH))
        .expect("Failed to initialize store");

    store.set("settings", serde_json::to_value(&settings).unwrap());
}

pub fn get_bindings(app: &AppHandle) -> HashMap<String, ShortcutBinding> {
    let settings = get_settings(app);

    settings.bindings
}

pub fn get_stored_binding(settings: &AppSettings, id: &str) -> Result<ShortcutBinding, String> {
    settings.bindings.get(id).cloned().ok_or_else(|| {
        warn!("Binding with id '{}' not found", id);
        "Ce raccourci n'existe pas dans Voice.".to_string()
    })
}

pub fn get_history_limit(app: &AppHandle) -> usize {
    let settings = get_settings(app);
    settings.history_limit
}

pub fn get_recording_retention_period(app: &AppHandle) -> RecordingRetentionPeriod {
    let settings = get_settings(app);
    settings.recording_retention_period
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_binding_returns_the_requested_binding() {
        let settings = get_default_settings();

        let result = get_stored_binding(&settings, "transcribe");

        assert_eq!(result.unwrap().id, "transcribe");
    }

    #[test]
    fn unknown_stored_binding_returns_an_error() {
        let settings = get_default_settings();

        let result = get_stored_binding(&settings, "unknown");

        assert_eq!(result.unwrap_err(), "Ce raccourci n'existe pas dans Voice.");
    }

    fn default_settings_json() -> serde_json::Value {
        serde_json::to_value(get_default_settings()).unwrap()
    }

    /// Chaque champ doit survivre à un store partiel : une clé absente ne doit jamais
    /// faire échouer l'analyse de tous les réglages (#1619). `json!({})` est le cas extrême.
    #[test]
    fn empty_store_parses_with_defaults() {
        let settings: AppSettings = serde_json::from_value(serde_json::json!({}))
            .expect("all AppSettings fields need serde defaults");
        // Voice : la bascule est l'activation par défaut.
        assert_eq!(settings.shortcut_activation, ShortcutActivation::Toggle);
        assert_eq!(settings.hold_threshold_ms, default_hold_threshold_ms());
        assert!(!settings.audio_feedback);
        assert!(settings.filler_word_removal_enabled);
        // Les raccourcis sont vides par défaut ; le chemin de chargement y fusionne les vraies valeurs par défaut.
        assert!(settings.bindings.is_empty());
    }

    /// Instantané figé d'un vrai store de réglages de l'époque v0.9.0, tel qu'écrit sur
    /// le disque. Il verrouille la compatibilité ascendante : il doit toujours s'analyser
    /// strictement (sans récupération). Les migrations de schéma peuvent ensuite
    /// réécrire les champs dont le sens natif a changé.
    ///
    /// Si un changement de schéma casse ce test, ne te contente PAS de mettre à jour la
    /// fixture : elle représente les stores présents sur les machines des utilisateurs.
    /// Ajoute un `#[serde(alias)]`/`#[serde(other)]` ou une migration unique dans
    /// `apply_settings_migrations` pour que les anciennes valeurs continuent de se
    /// charger, et n'étends la fixture qu'en même temps.
    #[test]
    fn frozen_v0_9_store_parses_strictly_then_migrates_device_index() {
        // Remarque : "log_level": 2, l'ancien format numérique, gardé volontairement.
        let stored: serde_json::Value = serde_json::from_str(
            r##"{
            "settings_schema_version": 1,
            "bindings": {
                "transcribe": {
                    "id": "transcribe",
                    "name": "Transcribe",
                    "description": "Converts your speech into text.",
                    "default_binding": "option+space",
                    "current_binding": "f13"
                },
                "transcribe_with_post_process": {
                    "id": "transcribe_with_post_process",
                    "name": "Transcribe with Post-Processing",
                    "description": "Converts your speech into text and applies AI post-processing.",
                    "default_binding": "option+shift+space",
                    "current_binding": "option+shift+space"
                },
                "cancel": {
                    "id": "cancel",
                    "name": "Cancel",
                    "description": "Cancels the current recording.",
                    "default_binding": "escape",
                    "current_binding": "escape"
                }
            },
            "push_to_talk": false,
            "audio_feedback": true,
            "audio_feedback_volume": 0.8,
            "sound_theme": "pop",
            "start_hidden": false,
            "autostart_enabled": true,
            "update_checks_enabled": true,
            "show_whats_new_on_update": true,
            "whats_new_last_seen_version": "0.9.0",
            "selected_model": "whisper-large-v3-turbo",
            "onboarding_completed": true,
            "always_on_microphone": false,
            "selected_microphone": "MacBook Pro Microphone",
            "selected_output_device": null,
            "translate_to_english": false,
            "selected_language": "en",
            "overlay_position": "bottom",
            "debug_mode": false,
            "log_level": 2,
            "custom_words": ["Voice", "Tauri"],
            "model_unload_timeout": "min5",
            "word_correction_threshold": 0.18,
            "history_limit": 5,
            "recording_retention_period": "preserve_limit",
            "paste_method": "ctrl_v",
            "clipboard_handling": "dont_modify",
            "auto_submit": false,
            "auto_submit_key": "enter",
            "post_process_enabled": false,
            "post_process_provider_id": "openai",
            "post_process_providers": [
                {
                    "id": "openai",
                    "label": "OpenAI",
                    "base_url": "https://api.openai.com/v1",
                    "allow_base_url_edit": false,
                    "models_endpoint": null,
                    "supports_structured_output": true
                }
            ],
            "post_process_api_keys": { "openai": "" },
            "post_process_models": { "openai": "gpt-4o-mini" },
            "post_process_prompts": [
                { "id": "default", "name": "Default", "prompt": "Clean up the transcript." }
            ],
            "post_process_selected_prompt_id": null,
            "mute_while_recording": false,
            "append_trailing_space": false,
            "app_language": "en",
            "experimental_enabled": false,
            "lazy_stream_close": false,
            "keyboard_implementation": "keyboard_hook",
            "show_tray_icon": true,
            "paste_delay_ms": 60,
            "external_script_path": null,
            "custom_filler_words": null,
            "transcribe_accelerator": "gpu",
            "ort_accelerator": "auto",
            "transcribe_gpu_device": 0,
            "extra_recording_buffer_ms": 0,
            "vad_enabled": true,
            "overlay_style": "live"
        }"##,
        )
        .expect("fixture is valid JSON");

        let mut settings: AppSettings = serde_json::from_value(stored.clone())
            .expect("a stored v0.9.0 settings object must keep parsing strictly");

        assert_eq!(settings.selected_model, "whisper-large-v3-turbo");
        assert_eq!(settings.bindings["transcribe"].current_binding, "f13");
        assert_eq!(settings.log_level, LogLevel::Debug);
        assert_eq!(settings.sound_theme, SoundTheme::Pop);
        assert!(settings.filler_word_removal_enabled);
        assert_eq!(settings.vad_backend, VadBackend::Silero);
        assert!(
            settings.long_form_chunking,
            "chunking is on for settings saved before it existed"
        );

        // L'indice entier de périphérique de 0.1 est effacé une fois pour transcribe.cpp 0.2.
        // Sans périphérique précis, l'ancien choix générique « GPU » devient Auto.
        assert!(apply_settings_migrations(&mut settings, &stored));
        assert_eq!(
            settings.settings_schema_version,
            CURRENT_SETTINGS_SCHEMA_VERSION
        );
        assert_eq!(
            settings.transcribe_accelerator,
            TranscribeAcceleratorSetting::Auto
        );
        // L'ancien booléen push_to_talk (false dans cette fixture) devient l'ancien mode
        // correspondant plutôt que le nouveau maintien ou bascule par défaut.
        assert_eq!(settings.shortcut_activation, ShortcutActivation::Toggle);
        assert_eq!(settings.transcribe_gpu_device, None);
    }

    #[test]
    fn salvage_preserves_valid_fields_when_one_value_is_invalid() {
        let mut stored = default_settings_json();
        let map = stored.as_object_mut().unwrap();
        map.insert(
            "selected_model".into(),
            serde_json::json!("parakeet-tdt-0.6b-v3"),
        );
        map.insert("onboarding_completed".into(), serde_json::json!(true));
        // Une variante d'enum que ce build ne connaît pas, par exemple écrite par une
        // version plus récente avant un retour en arrière.
        map.insert("sound_theme".into(), serde_json::json!("theremin"));
        stored["bindings"]["transcribe"]["current_binding"] = serde_json::json!("f13");

        // Précondition : c'est exactement l'échec d'analyse de tout le store de #1619, qui
        // réinitialisait auparavant tout aux valeurs par défaut.
        assert!(serde_json::from_value::<AppSettings>(stored.clone()).is_err());

        let salvaged = salvage_settings(&stored);
        assert_eq!(salvaged.selected_model, "parakeet-tdt-0.6b-v3");
        assert!(salvaged.onboarding_completed);
        assert_eq!(salvaged.bindings["transcribe"].current_binding, "f13");
        assert_eq!(salvaged.sound_theme, default_sound_theme());
    }

    #[test]
    fn salvage_drops_only_wrong_typed_fields() {
        let mut stored = default_settings_json();
        let map = stored.as_object_mut().unwrap();
        map.insert("paste_delay_ms".into(), serde_json::json!("sixty"));
        map.insert("sound_theme".into(), serde_json::json!(42));
        map.insert("custom_words".into(), serde_json::json!(["voice"]));

        assert!(serde_json::from_value::<AppSettings>(stored.clone()).is_err());

        let salvaged = salvage_settings(&stored);
        assert_eq!(salvaged.paste_delay_ms, default_paste_delay_ms());
        assert_eq!(salvaged.sound_theme, default_sound_theme());
        assert_eq!(salvaged.custom_words, vec!["voice".to_string()]);
    }

    #[test]
    fn salvage_of_poisoned_bindings_keeps_other_fields() {
        let mut stored = default_settings_json();
        let map = stored.as_object_mut().unwrap();
        // Une seule entrée malformée empoisonne toute la table des raccourcis, mais ne doit
        // pas entraîner le reste des réglages avec elle.
        map.insert(
            "bindings".into(),
            serde_json::json!({ "transcribe": { "id": 42 } }),
        );
        map.insert("selected_model".into(), serde_json::json!("whisper-small"));

        assert!(serde_json::from_value::<AppSettings>(stored.clone()).is_err());

        let salvaged = salvage_settings(&stored);
        assert_eq!(salvaged.selected_model, "whisper-small");
        let defaults = get_default_settings();
        assert_eq!(
            salvaged.bindings["transcribe"].current_binding,
            defaults.bindings["transcribe"].current_binding
        );
    }

    #[test]
    fn salvage_tolerates_unknown_keys() {
        let mut stored = default_settings_json();
        let map = stored.as_object_mut().unwrap();
        map.insert(
            "field_from_the_future".into(),
            serde_json::json!({ "nested": true }),
        );
        map.insert("selected_model".into(), serde_json::json!("kept"));
        map.insert("sound_theme".into(), serde_json::json!("theremin"));

        let salvaged = salvage_settings(&stored);
        assert_eq!(salvaged.selected_model, "kept");
        assert_eq!(salvaged.sound_theme, default_sound_theme());
    }

    #[test]
    fn salvage_of_non_object_store_falls_back_to_defaults() {
        for stored in [
            serde_json::json!("corrupt"),
            serde_json::json!(null),
            serde_json::json!([1, 2, 3]),
        ] {
            let salvaged = salvage_settings(&stored);
            assert_eq!(
                serde_json::to_value(&salvaged).unwrap(),
                default_settings_json()
            );
        }
    }

    #[test]
    fn default_settings_disable_auto_submit() {
        let settings = get_default_settings();
        assert!(!settings.auto_submit);
        assert_eq!(settings.auto_submit_key, AutoSubmitKey::Enter);
        assert_eq!(
            settings.settings_schema_version,
            CURRENT_SETTINGS_SCHEMA_VERSION
        );
    }

    #[test]
    fn default_overlay_style_is_live_when_overlay_defaults_on() {
        let settings = get_default_settings();
        assert_eq!(settings.overlay_style, OverlayStyle::Live);
    }

    #[test]
    fn overlay_migration_keeps_disabled_overlay_off() {
        let mut settings = get_default_settings();

        // Ancien store : la barre était masquée via l'ancienne position "none".
        let raw = serde_json::json!({
            "selected_model": "",
            "overlay_position": "none"
        });

        assert!(apply_settings_migrations(&mut settings, &raw));
        assert_eq!(settings.overlay_style, OverlayStyle::None);
    }

    #[test]
    fn legacy_none_overlay_position_deserializes_to_bottom() {
        // Un "none" enregistré ne doit pas faire échouer tout le chargement des réglages ;
        // l'alias serde le ramène sur Bottom (la visibilité relève de overlay_style).
        let raw = serde_json::json!({ "overlay_position": "none" });
        let position: OverlayPosition =
            serde_json::from_value(raw.get("overlay_position").unwrap().clone())
                .expect("legacy \"none\" should deserialize, not error");
        assert_eq!(position, OverlayPosition::Bottom);
    }

    #[test]
    fn overlay_migration_promotes_enabled_overlay_to_live() {
        let mut settings = get_default_settings();
        settings.overlay_position = OverlayPosition::Top;
        settings.overlay_style = OverlayStyle::Minimal;

        let raw = serde_json::json!({
            "selected_model": "",
            "overlay_position": "top"
        });

        assert!(apply_settings_migrations(&mut settings, &raw));
        assert_eq!(settings.overlay_style, OverlayStyle::Live);
        assert_eq!(settings.overlay_position, OverlayPosition::Top);
    }

    #[test]
    fn chinese_script_migration_only_carries_over_legacy_intents() {
        for (intent, language, script) in [
            ("zh-Hans", "zh", ChineseScript::Simplified),
            ("zh-Hant", "zh", ChineseScript::TraditionalTw),
            ("auto", "auto", ChineseScript::AsTranscribed),
        ] {
            let mut settings = get_default_settings();
            settings.selected_language = intent.to_string();
            settings.chinese_script = ChineseScript::TraditionalTw;
            let raw = serde_json::json!({ "selected_language": intent });

            assert!(apply_settings_migrations(&mut settings, &raw));
            assert_eq!(settings.selected_language, language);
            assert_eq!(settings.chinese_script, script);
        }
    }

    /// Langues parlées remplies pour un utilisateur passé par le premier lancement qui
    /// met à jour avec ces réglages stockés (fusionnés sur les valeurs par défaut, comme
    /// se désérialise un fichier stocké).
    fn backfilled(stored: serde_json::Value) -> AppSettings {
        let mut raw = serde_json::json!({
            "onboarding_completed": true,
            "selected_language": "auto",
            "app_language": "en"
        });
        raw.as_object_mut()
            .unwrap()
            .extend(stored.as_object().unwrap().clone());
        let mut settings: AppSettings = serde_json::from_value(raw.clone()).unwrap();
        apply_settings_migrations(&mut settings, &raw);
        settings
    }

    #[test]
    fn spoken_languages_backfill_guesses_with_english_included() {
        for (stored, spoken) in [
            (
                serde_json::json!({ "selected_language": "de" }),
                vec!["de", "en"],
            ),
            (serde_json::json!({ "selected_language": "en" }), vec!["en"]),
            (
                serde_json::json!({ "selected_language": "zh-Hant" }),
                vec!["zh", "en"],
            ),
            (
                serde_json::json!({ "chinese_script": "traditional" }),
                vec!["zh", "en"],
            ),
            (
                serde_json::json!({ "chinese_script": "as_transcribed" }),
                vec!["en"],
            ),
            // Une langue choisie passe en premier, celle de l'app suit.
            (
                serde_json::json!({ "selected_language": "fr", "app_language": "de" }),
                vec!["fr", "de", "en"],
            ),
        ] {
            assert_eq!(
                backfilled(stored.clone()).spoken_languages,
                spoken,
                "{stored}"
            );
        }
    }

    #[test]
    #[ignore = "Voice: Cantonese is not offered by the reduced catalog"]
    fn spoken_languages_backfill_keeps_cantonese_on_hong_kong_forms() {
        let settings = backfilled(serde_json::json!({
            "selected_language": "yue",
            "chinese_script": "traditional"
        }));

        assert_eq!(settings.spoken_languages, vec!["yue", "en"]);
        assert_eq!(settings.chinese_script, ChineseScript::TraditionalHk);
    }

    #[test]
    fn spoken_languages_backfill_leaves_chosen_and_unasked_alone() {
        let chosen = backfilled(serde_json::json!({
            "selected_language": "de",
            "spoken_languages": ["ja"]
        }));
        assert_eq!(chosen.spoken_languages, vec!["ja"]);

        let unasked = backfilled(serde_json::json!({
            "onboarding_completed": false,
            "selected_language": "de"
        }));
        assert!(unasked.spoken_languages.is_empty());
    }

    #[test]
    fn shortcut_activation_migration_maps_push_to_talk_true() {
        let mut settings = get_default_settings();
        let raw = serde_json::json!({
            "selected_model": "",
            "push_to_talk": true
        });

        assert!(apply_settings_migrations(&mut settings, &raw));
        assert_eq!(settings.shortcut_activation, ShortcutActivation::PushToTalk);
    }

    #[test]
    fn shortcut_activation_migration_maps_push_to_talk_false() {
        let mut settings = get_default_settings();
        let raw = serde_json::json!({
            "selected_model": "",
            "push_to_talk": false
        });

        assert!(apply_settings_migrations(&mut settings, &raw));
        assert_eq!(settings.shortcut_activation, ShortcutActivation::Toggle);
    }

    #[test]
    fn shortcut_activation_migration_respects_explicit_new_key() {
        let mut settings = get_default_settings();
        settings.shortcut_activation = ShortcutActivation::HoldOrToggle;
        let raw = serde_json::json!({
            "selected_model": "",
            "push_to_talk": true,
            "shortcut_activation": "hold_or_toggle"
        });

        apply_settings_migrations(&mut settings, &raw);
        assert_eq!(
            settings.shortcut_activation,
            ShortcutActivation::HoldOrToggle
        );
    }

    #[test]
    fn shortcut_activation_defaults_to_hold_or_toggle_without_legacy_key() {
        // Voice : le maintien ou bascule est l'activation par défaut (un appui court
        // verrouille l'enregistrement, un appui long est un appui-pour-parler).
        let mut settings = get_default_settings();
        let raw = serde_json::json!({ "selected_model": "" });

        apply_settings_migrations(&mut settings, &raw);
        assert_eq!(
            settings.shortcut_activation,
            ShortcutActivation::HoldOrToggle
        );
    }

    #[test]
    fn gpu_device_migration_resets_legacy_positive_selection_to_auto() {
        let mut settings = get_default_settings();
        settings.transcribe_accelerator = TranscribeAcceleratorSetting::Gpu;

        let raw = serde_json::json!({
            "transcribe_accelerator": "gpu",
            "transcribe_gpu_device": 2
        });

        assert!(apply_settings_migrations(&mut settings, &raw));
        assert_eq!(
            settings.transcribe_accelerator,
            TranscribeAcceleratorSetting::Auto
        );
        assert_eq!(settings.transcribe_gpu_device, None);
        assert_eq!(
            settings.settings_schema_version,
            CURRENT_SETTINGS_SCHEMA_VERSION
        );
    }

    #[test]
    fn gpu_device_migration_maps_v1_automatic_gpu_to_auto() {
        let raw = serde_json::json!({
            "settings_schema_version": 1,
            "transcribe_accelerator": "gpu",
            "transcribe_gpu_device": 2
        });
        let mut settings: AppSettings = serde_json::from_value(raw.clone()).unwrap();

        assert!(apply_settings_migrations(&mut settings, &raw));
        assert_eq!(
            settings.transcribe_accelerator,
            TranscribeAcceleratorSetting::Auto
        );
        assert_eq!(settings.transcribe_gpu_device, None);
    }

    #[test]
    fn gpu_device_migration_maps_current_automatic_gpu_to_auto() {
        let raw = serde_json::json!({
            "settings_schema_version": CURRENT_SETTINGS_SCHEMA_VERSION,
            "onboarding_completed": false,
            "whats_new_last_seen_version": default_whats_new_last_seen_version(),
            "overlay_style": "live",
            "transcribe_accelerator": "gpu",
            "transcribe_gpu_device": null
        });
        let mut settings: AppSettings = serde_json::from_value(raw.clone()).unwrap();

        assert!(apply_settings_migrations(&mut settings, &raw));
        assert_eq!(
            settings.transcribe_accelerator,
            TranscribeAcceleratorSetting::Auto
        );
        assert_eq!(settings.transcribe_gpu_device, None);
    }

    #[test]
    fn gpu_device_migration_keeps_current_stable_selection() {
        let mut settings = get_default_settings();
        settings.transcribe_accelerator = TranscribeAcceleratorSetting::Gpu;
        settings.transcribe_gpu_device = Some("[\"vulkan\",\"id\",\"0000:01:00.0\"]".into());

        let raw = serde_json::json!({
            "settings_schema_version": CURRENT_SETTINGS_SCHEMA_VERSION,
            "onboarding_completed": false,
            "whats_new_last_seen_version": default_whats_new_last_seen_version(),
            "overlay_style": "live",
            "chinese_script": "as_transcribed",
            "transcribe_accelerator": "gpu",
            "transcribe_gpu_device": settings.transcribe_gpu_device
        });

        assert!(!apply_settings_migrations(&mut settings, &raw));
        assert_eq!(
            settings.transcribe_gpu_device.as_deref(),
            Some("[\"vulkan\",\"id\",\"0000:01:00.0\"]")
        );
    }

    #[test]
    fn voice_migration_makes_ctrl_win_hold_or_toggle_once() {
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "shortcut_activation": "toggle",
            "hold_threshold_ms": 800
        }))
        .unwrap();
        assert_eq!(settings.voice_settings_version, 0);
        assert!(apply_voice_migrations(&mut settings));
        assert_eq!(
            settings.shortcut_activation,
            ShortcutActivation::HoldOrToggle
        );
        assert_eq!(settings.hold_threshold_ms, 300);
        assert_eq!(
            settings.voice_settings_version,
            CURRENT_VOICE_SETTINGS_VERSION
        );

        // Un choix ultérieur de l'utilisateur est conservé.
        settings.shortcut_activation = ShortcutActivation::Toggle;
        assert!(!apply_voice_migrations(&mut settings));
        assert_eq!(settings.shortcut_activation, ShortcutActivation::Toggle);
    }

    #[test]
    fn voice_migration_2_moves_the_old_unload_default_to_ten_minutes() {
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "voice_settings_version": 1,
            "shortcut_activation": "toggle",
            "model_unload_timeout": "min5"
        }))
        .unwrap();
        assert!(apply_voice_migrations(&mut settings));
        assert_eq!(settings.model_unload_timeout, ModelUnloadTimeout::Min10);
        // La version 1 a déjà tourné : la bascule de l'utilisateur reste.
        assert_eq!(settings.shortcut_activation, ShortcutActivation::Toggle);
        assert_eq!(
            settings.voice_settings_version,
            CURRENT_VOICE_SETTINGS_VERSION
        );

        // Toute autre valeur a été choisie par l'utilisateur et est conservée.
        let mut chosen: AppSettings = serde_json::from_value(serde_json::json!({
            "voice_settings_version": 1,
            "model_unload_timeout": "hour1"
        }))
        .unwrap();
        assert!(apply_voice_migrations(&mut chosen));
        assert_eq!(chosen.model_unload_timeout, ModelUnloadTimeout::Hour1);

        // Après la migration, un Min5 ultérieur vient de l'utilisateur et reste.
        chosen.model_unload_timeout = ModelUnloadTimeout::Min5;
        assert!(!apply_voice_migrations(&mut chosen));
        assert_eq!(chosen.model_unload_timeout, ModelUnloadTimeout::Min5);
    }

    #[test]
    fn voice_migration_2_drops_the_post_process_shortcut_and_frenchifies() {
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "voice_settings_version": 1,
            "bindings": {
                "transcribe": {
                    "id": "transcribe",
                    "name": "Transcribe",
                    "description": "Converts your speech into text.",
                    "default_binding": "ctrl+super",
                    "current_binding": "f13"
                },
                "transcribe_with_post_process": {
                    "id": "transcribe_with_post_process",
                    "name": "Transcribe with Post-Processing",
                    "description": "Converts your speech into text and applies AI post-processing.",
                    "default_binding": "ctrl+shift+space",
                    "current_binding": "ctrl+shift+space"
                },
                "cancel": {
                    "id": "cancel",
                    "name": "Cancel",
                    "description": "Cancels the current recording.",
                    "default_binding": "escape",
                    "current_binding": "escape"
                }
            }
        }))
        .unwrap();
        assert!(apply_voice_migrations(&mut settings));
        assert!(!settings
            .bindings
            .contains_key("transcribe_with_post_process"));
        let transcribe = &settings.bindings["transcribe"];
        assert_eq!(transcribe.name, crate::voice::shortcuts::TRANSCRIBE_NAME);
        // La touche propre à l'utilisateur reste.
        assert_eq!(transcribe.current_binding, "f13");
        assert_eq!(
            settings.bindings["cancel"].name,
            crate::voice::shortcuts::CANCEL_NAME
        );
    }

    #[test]
    fn fresh_installs_get_voice_defaults() {
        let settings = get_default_settings();
        assert_eq!(
            settings.shortcut_activation,
            ShortcutActivation::HoldOrToggle
        );
        assert_eq!(settings.hold_threshold_ms, 300);
        assert_eq!(
            settings.llm_model,
            crate::voice::llm::catalog::DEFAULT_LLM_MODEL_ID
        );
        assert!(settings.overlay_always_visible);
        assert!(settings.command_mode_enabled);
        assert!(settings.bar_hidden_in_screen_share);
        assert!(!settings.press_enter_command);
        assert!(settings.learn_from_corrections);
        assert_eq!(settings.model_unload_timeout, ModelUnloadTimeout::Min10);
        assert!(!settings
            .bindings
            .values()
            .any(|b| ["Transcribe", "Cancel"].contains(&b.name.as_str())));
        assert_eq!(
            settings.voice_settings_version,
            CURRENT_VOICE_SETTINGS_VERSION
        );
    }

    #[test]
    fn a_store_with_the_retired_provider_keys_still_parses() {
        let settings: AppSettings = serde_json::from_value(serde_json::json!({
            "post_process_provider_id": "openai",
            "post_process_api_keys": { "openai": "sk-test" },
            "post_process_prompts": [],
            "press_enter_command": true
        }))
        .unwrap();
        assert!(settings.press_enter_command);
        assert!(!format!("{settings:?}").contains("sk-test"));
    }
}
