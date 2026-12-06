//! Textes français des erreurs qu'un avis ou une notification affiche sous son
//! titre. Les bibliothèques tierces (voice-recorder, transcribe.cpp, hf-hub)
//! rédigent leurs erreurs en anglais pour les développeurs : l'appelant journalise
//! cette cause et affiche à la place l'un de ces textes.

use voice_recorder::ErrorKind;

/// Un enregistrement est déjà en cours.
pub const ALREADY_RECORDING: &str = "Une dictée est déjà en cours.";
/// Le micro a été fermé entre deux vérifications.
pub const RECORDER_NOT_READY: &str = "Le micro n'est pas prêt. Réessaie dans un instant.";
/// Le détecteur de voix n'a pas pu être chargé.
pub const VOICE_DETECTION_FAILED: &str =
    "La détection de la voix n'a pas pu démarrer. Redémarre Voice puis réessaie.";
/// Aucun modèle de transcription n'est chargé.
pub const MODEL_NOT_LOADED: &str =
    "Aucun modèle de transcription n'est chargé. Choisis-en un dans Modèles.";
/// Le modèle n'est pas sur le disque.
pub const MODEL_NOT_DOWNLOADED: &str = "Le modèle n'est pas téléchargé.";
/// Le moteur de transcription a échoué pendant la transcription.
pub const ENGINE_FAILED: &str =
    "Le moteur de transcription a rencontré une erreur. Réessaie ; si ça recommence, redémarre Voice.";
/// Le moteur de transcription n'a pas pu charger le modèle.
pub const ENGINE_LOAD_FAILED: &str = "Le moteur de transcription n'a pas pu ouvrir ce modèle.";
/// Un téléchargement de modèle a échoué pour une raison sur laquelle la personne ne peut pas agir précisément.
pub const DOWNLOAD_FAILED: &str = "Vérifie ta connexion puis relance le téléchargement.";
/// Un téléchargement de modèle a rempli le disque.
pub const DISK_FULL: &str =
    "Il n'y a plus assez de place sur le disque. Libère de l'espace puis relance le téléchargement.";

/// Ce qui n'a pas marché avec le micro, pour une erreur d'enregistreur de type `kind`.
#[must_use]
pub fn recorder_message(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::DeviceUnavailable => {
            "Aucun micro n'est disponible. Branche-en un ou choisis-en un autre dans les réglages."
        }
        ErrorKind::DeviceBusy => {
            "Une autre application utilise le micro en exclusivité. Ferme-la puis réessaie."
        }
        ErrorKind::PermissionDenied => {
            "L'accès au micro est bloqué dans les paramètres de confidentialité de Windows."
        }
        ErrorKind::UnsupportedFormat | ErrorKind::InvalidChannel => {
            "Ce micro ne propose pas un format audio que Voice sait lire. Choisis un autre micro ou un autre canal."
        }
        ErrorKind::OpenTimedOut => "Le micro a mis trop de temps à s'ouvrir. Réessaie.",
        ErrorKind::NoAudio | ErrorKind::Stalled => {
            "Le micro ne transmet aucun son. Vérifie qu'il est branché et allumé."
        }
        ErrorKind::DeviceLost => "Le micro a été débranché ou désactivé.",
        ErrorKind::AlreadyRecording => ALREADY_RECORDING,
        _ => "Le micro n'a pas pu démarrer. Réessaie ou choisis un autre micro.",
    }
}

/// Le détail d'un démarrage d'enregistrement raté. Une erreur d'enregistreur est
/// décrite par son type ; les erreurs propres à Voice parlent déjà français.
#[must_use]
pub fn recording(error: &anyhow::Error) -> String {
    match error.downcast_ref::<voice_recorder::Error>() {
        Some(recorder) => recorder_message(recorder.kind()).to_owned(),
        None => error.to_string(),
    }
}

/// Le détail d'un téléchargement de modèle raté.
#[must_use]
pub fn model_download(error: &anyhow::Error) -> String {
    let disk_full = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::StorageFull)
    });
    if disk_full {
        DISK_FULL
    } else {
        DOWNLOAD_FAILED
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_kinds_read_in_french() {
        assert!(recorder_message(ErrorKind::DeviceBusy).contains("exclusivité"));
        assert!(recorder_message(ErrorKind::PermissionDenied).contains("confidentialité"));
        assert_eq!(
            recorder_message(ErrorKind::AlreadyRecording),
            ALREADY_RECORDING
        );
        // Un type sans texte propre reçoit quand même un texte français.
        assert!(recorder_message(ErrorKind::Processing).starts_with("Le micro"));
    }

    #[test]
    fn voice_errors_keep_their_own_text() {
        let error = anyhow::anyhow!(ALREADY_RECORDING);
        assert_eq!(recording(&error), ALREADY_RECORDING);
    }

    #[test]
    fn a_full_disk_is_named_and_the_rest_is_generic() {
        let full = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::StorageFull))
            .context("Failed to write the model");
        assert_eq!(model_download(&full), DISK_FULL);

        let network =
            anyhow::anyhow!("Download failed from Hugging Face (timeout) and 1 mirror(s)");
        assert_eq!(model_download(&network), DOWNLOAD_FAILED);
    }
}
