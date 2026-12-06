use rodio::cpal;

/// L'hôte CPAL par lequel passent les sons de retour : l'hôte par défaut. La capture
/// du micro choisit son propre hôte dans voice-recorder.
pub fn get_cpal_host() -> cpal::Host {
    cpal::default_host()
}
