//! État de la barre flottante, envoyé à la barre et à la fenêtre principale
//! par l'événement `overlay-state`.
//!
//! Seuls les décisions et les textes vivent ici ; `crate::overlay` affiche,
//! déplace et masque la fenêtre.

use crate::notices::NoticeCode;
use serde::Serialize;
use specta::Type;
use std::time::{Duration, Instant};

/// Nom de l'événement qui porte l'état de la barre.
pub const EVENT: &str = "overlay-state";

/// Durée pendant laquelle « masquer une heure » cache la barre.
pub const HIDE_DURATION: Duration = Duration::from_hours(1);

/// Ce que la barre affiche.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum BarPhase {
    Idle,
    Recording,
    Transcribing,
    Formatting,
    Error,
}

/// Contenu de l'événement `overlay-state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OverlayState {
    pub state: BarPhase,
    /// Court texte français pour la barre, si l'état en a un.
    pub message: Option<String>,
    /// La session est une instruction du mode commande.
    pub command_mode: bool,
}

impl OverlayState {
    /// L'état avec son message par défaut.
    #[must_use]
    pub fn new(state: BarPhase, command_mode: bool) -> Self {
        Self {
            state,
            message: default_message(state, command_mode).map(str::to_owned),
            command_mode,
        }
    }

    /// Une erreur avec son message en français.
    #[must_use]
    pub fn error(message: &str) -> Self {
        Self {
            state: BarPhase::Error,
            message: Some(message.to_owned()),
            command_mode: false,
        }
    }
}

/// Texte par défaut de chaque état (tutoiement, français).
#[must_use]
pub fn default_message(state: BarPhase, command_mode: bool) -> Option<&'static str> {
    match (state, command_mode) {
        (BarPhase::Idle, _) => Some("Appuie sur Ctrl + Win pour dicter"),
        (BarPhase::Recording, true) => Some("Mode commande : dis ta consigne"),
        (BarPhase::Recording, false) | (BarPhase::Error, _) => None,
        (BarPhase::Transcribing, _) => Some("Transcription…"),
        (BarPhase::Formatting, true) => Some("Rédaction…"),
        (BarPhase::Formatting, false) => Some("Mise en forme…"),
    }
}

/// La phase d'un des états propres à la fenêtre de la barre (`show-overlay`).
/// Les avis sont envoyés comme des erreurs avec leur propre message.
#[must_use]
pub fn phase_of_overlay(state: &str) -> Option<BarPhase> {
    match state {
        "idle" => Some(BarPhase::Idle),
        "recording" | "streaming" => Some(BarPhase::Recording),
        "transcribing" => Some(BarPhase::Transcribing),
        "processing" => Some(BarPhase::Formatting),
        _ => None,
    }
}

/// Message français pour la barre quand un avis de dictée la remplace.
#[must_use]
pub fn notice_message(code: NoticeCode) -> &'static str {
    match code {
        NoticeCode::TranscriptionFailed | NoticeCode::FileTranscriptionFailed => {
            "La transcription a échoué. Réessaie."
        }
        NoticeCode::PasteFailed => MESSAGE_PASTE_FAILED,
        NoticeCode::PasteBlockedElevated => {
            "Cette fenêtre est en mode administrateur : Voice ne peut pas y coller."
        }
        NoticeCode::NoMicrophone => "Aucun micro trouvé. Branche un micro ou choisis-en un.",
        NoticeCode::MicrophoneSilent => {
            "Ton micro n'envoie que du silence. Vérifie qu'il n'est pas coupé."
        }
        NoticeCode::MicPermissionDenied => {
            "Windows bloque l'accès au micro. Autorise-le dans les paramètres."
        }
        NoticeCode::RecordingFailed => "L'enregistrement n'a pas pu démarrer. Réessaie.",
        NoticeCode::ModelLoadFailed => "Le modèle de transcription n'a pas pu se charger.",
        NoticeCode::NoModelSelected => "Choisis d'abord un modèle de transcription.",
        NoticeCode::PostProcessFailed | NoticeCode::FilePostProcessFailed => MESSAGE_CLEANUP_FAILED,
    }
}

/// Le collage a échoué (presse-papiers tenu par une autre app, touches refusées) :
/// le texte est gardé dans l'Historique, et copié dès que le presse-papiers se libère.
pub const MESSAGE_PASTE_FAILED: &str = "Je n'ai pas pu coller : le texte est dans ton historique.";
/// Le nettoyage a échoué ou a été trop lent : le texte brut est parti.
pub const MESSAGE_CLEANUP_FAILED: &str = "Mise en forme indisponible : texte brut collé.";
/// Le mode commande n'a reçu aucune réponse ; la sélection est intacte.
pub const MESSAGE_COMMAND_FAILED: &str =
    "Le mode commande n'a pas abouti. Ta sélection n'a pas changé.";
/// Le mode commande a besoin d'un LLM local.
pub const MESSAGE_COMMAND_UNAVAILABLE: &str =
    "Le mode commande a besoin du modèle de mise en forme. Télécharge-le dans Modèles.";
/// Rien n'a été entendu comme instruction.
pub const MESSAGE_COMMAND_EMPTY: &str = "Je n'ai pas entendu de consigne.";
/// Une instruction portant sur un texte (« passe ce texte en vouvoiement »)
/// sans rien de sélectionné.
pub const MESSAGE_COMMAND_NO_SELECTION: &str =
    "Sélectionne d'abord le texte à modifier, puis redonne ta consigne.";

/// « Masquer une heure » et le réglage « barre toujours visible ».
#[derive(Debug, Default)]
pub struct Visibility {
    hidden_until: Option<Instant>,
}

impl Visibility {
    /// Visible (utilisable dans un `static`).
    #[must_use]
    pub const fn new() -> Self {
        Self { hidden_until: None }
    }

    /// Masque la barre jusqu'à `now + HIDE_DURATION`.
    pub fn hide_for_an_hour(&mut self, now: Instant) {
        self.hidden_until = Some(now + HIDE_DURATION);
    }

    /// La réaffiche avant la fin de l'heure.
    pub fn unhide(&mut self) {
        self.hidden_until = None;
    }

    /// Indique si l'utilisateur a masqué la barre et que l'heure n'est pas finie.
    #[must_use]
    pub fn is_hidden(&self, now: Instant) -> bool {
        self.hidden_until.is_some_and(|until| now < until)
    }

    /// Indique si la barre au repos s'affiche entre deux dictées.
    #[must_use]
    pub fn shows_idle(&self, always_visible: bool, now: Instant) -> bool {
        always_visible && !self.is_hidden(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_serialize_like_the_contract() {
        let json = serde_json::to_value(OverlayState::new(BarPhase::Formatting, false)).unwrap();
        assert_eq!(json["state"], "formatting");
        assert_eq!(json["message"], "Mise en forme…");
        assert_eq!(json["commandMode"], false);
        for (phase, name) in [
            (BarPhase::Idle, "idle"),
            (BarPhase::Recording, "recording"),
            (BarPhase::Transcribing, "transcribing"),
            (BarPhase::Error, "error"),
        ] {
            assert_eq!(serde_json::to_value(phase).unwrap(), name);
        }
    }

    #[test]
    fn idle_reminds_the_shortcut_and_recording_stays_quiet() {
        assert_eq!(
            OverlayState::new(BarPhase::Idle, false).message.as_deref(),
            Some("Appuie sur Ctrl + Win pour dicter")
        );
        assert_eq!(OverlayState::new(BarPhase::Recording, false).message, None);
        assert!(OverlayState::new(BarPhase::Recording, true)
            .message
            .unwrap()
            .contains("Mode commande"));
    }

    #[test]
    fn every_notice_has_a_french_message() {
        for code in [
            NoticeCode::TranscriptionFailed,
            NoticeCode::PasteFailed,
            NoticeCode::PasteBlockedElevated,
            NoticeCode::NoMicrophone,
            NoticeCode::MicrophoneSilent,
            NoticeCode::MicPermissionDenied,
            NoticeCode::RecordingFailed,
            NoticeCode::ModelLoadFailed,
            NoticeCode::NoModelSelected,
            NoticeCode::PostProcessFailed,
            NoticeCode::FileTranscriptionFailed,
            NoticeCode::FilePostProcessFailed,
        ] {
            let message = notice_message(code);
            assert_ne!(message, "");
        }
        assert!(notice_message(NoticeCode::PasteFailed).contains("historique"));
        assert_eq!(
            OverlayState::error(MESSAGE_CLEANUP_FAILED).state,
            BarPhase::Error
        );
    }

    #[test]
    fn overlay_states_map_to_bar_phases() {
        assert_eq!(phase_of_overlay("streaming"), Some(BarPhase::Recording));
        assert_eq!(phase_of_overlay("processing"), Some(BarPhase::Formatting));
        assert_eq!(
            phase_of_overlay("transcribing"),
            Some(BarPhase::Transcribing)
        );
        assert_eq!(phase_of_overlay("idle"), Some(BarPhase::Idle));
        assert_eq!(phase_of_overlay("notice"), None);
    }

    #[test]
    fn hiding_lasts_one_hour() {
        let mut visibility = Visibility::default();
        let t0 = Instant::now();
        assert!(visibility.shows_idle(true, t0));
        assert!(!visibility.shows_idle(false, t0));
        visibility.hide_for_an_hour(t0);
        assert!(!visibility.shows_idle(true, t0 + Duration::from_mins(59)));
        assert!(visibility.shows_idle(true, t0 + HIDE_DURATION));
        visibility.hide_for_an_hour(t0);
        visibility.unhide();
        assert!(visibility.shows_idle(true, t0));
    }
}
