//! Voice ne garde aucun audio de dictée sur le disque et ne fait aucun appel réseau de
//! lui-même. Les fonctions héritées qui dépendent d'enregistrements stockés (lecture,
//! « transcrire à nouveau », transcription d'un fichier dans l'Historique, le dossier
//! des enregistrements) répondent à la place par ces erreurs.

use thiserror::Error;

/// Pourquoi une fonction héritée n'est pas disponible dans Voice.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PrivacyError {
    /// Transcrire un fichier impliquait d'en écrire une copie WAV dans `recordings/`.
    #[error(
        "Voice ne transcrit pas de fichiers audio : aucun audio n'est enregistré sur le disque"
    )]
    FileTranscriptionDisabled,
    /// L'Historique ne garde que le texte : il n'y a donc rien à lire ni à relancer.
    #[error("Voice ne conserve pas l'audio des dictées : l'historique ne garde que le texte")]
    NoStoredAudio,
}

impl PrivacyError {
    /// Le message pour les commandes Tauri, qui signalent les erreurs sous forme de chaînes.
    #[must_use]
    pub fn message(&self) -> String {
        self.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_french_and_distinct() {
        let all = [
            PrivacyError::FileTranscriptionDisabled,
            PrivacyError::NoStoredAudio,
        ];
        let messages: Vec<String> = all.iter().map(PrivacyError::message).collect();
        for (i, message) in messages.iter().enumerate() {
            assert!(message.starts_with("Voice "), "{message}");
            assert!(!messages[i + 1..].contains(message), "{message} repeated");
        }
    }
}
