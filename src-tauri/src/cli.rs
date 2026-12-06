use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug, Clone, Default)]
#[command(name = "voice", about = "Voice : dictée vocale locale")]
pub struct CliArgs {
    /// Démarre avec la fenêtre principale masquée
    #[arg(long)]
    pub start_hidden: bool,

    /// Désactive l'icône de la zone de notification
    #[arg(long)]
    pub no_tray: bool,

    /// Démarre ou arrête une dictée (envoyé à l'instance en cours, ou lance
    /// l'enregistrement une fois Voice démarré)
    #[arg(long)]
    pub toggle_transcription: bool,

    /// Démarre ou arrête une dictée avec post-traitement (envoyé à l'instance
    /// en cours, ou lance l'enregistrement une fois Voice démarré)
    #[arg(long)]
    pub toggle_post_process: bool,

    /// Annule l'opération en cours (envoyé à l'instance en cours ; sans effet
    /// si Voice ne tourne pas encore)
    #[arg(long)]
    pub cancel: bool,

    /// Active le mode débogage avec des journaux détaillés
    #[arg(long)]
    pub debug: bool,

    /// Recette : la prochaine dictée de l'instance en cours entend ce WAV à
    /// la place du micro (build `--features recette` seulement)
    #[cfg(feature = "recette")]
    #[arg(long, value_name = "WAV")]
    pub recette_wav: Option<PathBuf>,

    /// Transcrit ce WAV (16 kHz mono) sans interface, puis quitte. Même
    /// chemin de transcription que l'app, sans micro, sans suppression des
    /// silences et sans téléchargement (le modèle doit déjà être installé).
    /// Un long audio est découpé aux pauses, comme dans l'app.
    #[arg(short = 'f', long, value_name = "WAV")]
    pub transcribe_file: Option<PathBuf>,

    /// Identifiant du modèle à charger pour --transcribe-file (par défaut :
    /// le modèle sélectionné)
    #[arg(long)]
    pub model: Option<String>,

    /// Impose le périphérique de calcul de --transcribe-file par son index
    /// (voir --list-devices). Sans cette option, le réglage d'accélération
    /// enregistré s'applique.
    #[arg(long, value_name = "N")]
    pub device_index: Option<usize>,

    /// Liste les périphériques de calcul de transcribe.cpp (avec leur index),
    /// puis quitte
    #[arg(long)]
    pub list_devices: bool,

    /// Liste les modèles disponibles (avec leur identifiant), puis quitte.
    /// Passe un identifiant à --model. Accepte --json.
    #[arg(long)]
    pub list_models: bool,

    /// Répète la transcription N fois (best_ms donne le passage le plus rapide)
    #[arg(long, value_name = "N")]
    pub repeat: Option<usize>,

    /// Écrit les résultats de --transcribe-file en JSON
    #[arg(long)]
    pub json: bool,
}
