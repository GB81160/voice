use anyhow::Result;

use crate::audio_toolkit::constants;

pub const VAD_PREFILL_MS: u64 = 450;
pub const VAD_OFFLINE_HANGOVER_MS: u64 = 450;
pub const VAD_STREAMING_HANGOVER_MS: u64 = 1650;
pub const VAD_ONSET_MS: u64 = 60;

/// Convertit une durée de réglage VAD en trames entières du détecteur, arrondie au-dessus
/// pour qu'un autre backend ne raccourcisse jamais l'attaque, le pré-roll ou la traîne de maintien de l'app.
pub const fn frames_for_duration_ms(duration_ms: u64, frame_samples: usize) -> usize {
    assert!(frame_samples > 0, "VAD frame size must be non-zero");
    let numerator = duration_ms * constants::WHISPER_SAMPLE_RATE as u64;
    let denominator = frame_samples as u64 * 1000;
    numerator.div_ceil(denominator) as usize
}

pub enum VadFrame<'a> {
    /// Parole : peut regrouper plusieurs trames (pré-remplissage + courante + maintien)
    Speech(&'a [f32]),
    /// Non-parole (silence, bruit). Le code en aval peut l'ignorer.
    Noise,
}

impl<'a> VadFrame<'a> {
    #[inline]
    pub fn is_speech(&self) -> bool {
        matches!(self, VadFrame::Speech(_))
    }
}

pub trait VoiceActivityDetector: Send + Sync {
    /// API de streaming principale : fournit une trame à la taille du backend, reçoit une décision garder/écarter.
    fn push_frame<'a>(&'a mut self, frame: &'a [f32]) -> Result<VadFrame<'a>>;

    /// Nombre d'échantillons mono 16 kHz requis par prédiction.
    fn frame_samples(&self) -> usize;

    fn is_voice(&mut self, frame: &[f32]) -> Result<bool> {
        Ok(self.push_frame(frame)?.is_speech())
    }

    /// Règle la traîne de maintien après la parole (en trames à la taille du backend)
    /// appliquée aux trames suivantes. Les détecteurs sans traîne de lissage peuvent l'ignorer.
    fn set_hangover_frames(&mut self, _frames: usize) {}

    /// Instantané de diagnostic de fin d'enregistrement, pris après la dernière trame.
    /// Purement observationnel : les implémentations ne doivent pas changer ce qu'elles émettent.
    /// Les détecteurs sans état de lissage renvoient None.
    fn tail_report(&self) -> Option<VadTailReport> {
        None
    }

    fn reset(&mut self) {}
}

/// Les probabilités de parole propres à un détecteur, avant tout seuil ou lissage :
/// ce sur quoi coupe le découpage des longs audios.
pub trait SpeechScorer: VoiceActivityDetector {
    /// Une probabilité par trame de `frames`, qui doivent être des trames entières.
    /// L'évaluation reprend à partir des trames évaluées avant, donc un clip évalué en
    /// plusieurs morceaux obtient les mêmes probabilités qu'évalué d'un coup.
    fn score(&mut self, frames: &[f32]) -> Result<Vec<f32>>;
}

fn check_whole_frames(frames: &[f32], frame_samples: usize) -> Result<()> {
    if !frames.len().is_multiple_of(frame_samples) {
        anyhow::bail!(
            "expected whole {frame_samples}-sample frames, got {} samples",
            frames.len()
        );
    }
    Ok(())
}

/// Instantané de fin d'enregistrement de l'état d'un détecteur à lissage. Des trames
/// voisées dans la traîne retenue suggèrent, sans le prouver, qu'un dernier mot a été
/// coupé à l'arrêt ; un rapport propre n'exclut pas non plus une perte due à la VAD
/// (une parole finale faible peut être classée comme bruit).
#[derive(Debug, Clone, Copy)]
pub struct VadTailReport {
    /// Trames finales mises en tampon mais jamais émises vers l'aval.
    pub withheld_frames: usize,
    /// Combien de ces trames retenues la VAD interne a classées comme voisées.
    pub withheld_voiced_frames: usize,
    pub in_speech: bool,
    /// Trames voisées comptées pour une attaque de parole non confirmée.
    pub onset_counter: usize,
    pub hangover_counter: usize,
}

mod earshot;
mod silero;
mod smoothed;

pub use earshot::EarshotVad;
pub use silero::SileroVad;
pub use smoothed::SmoothedVad;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_profiles_preserve_silero_timings() {
        assert_eq!(frames_for_duration_ms(VAD_PREFILL_MS, 512), 15);
        assert_eq!(frames_for_duration_ms(VAD_OFFLINE_HANGOVER_MS, 512), 15);
        assert_eq!(frames_for_duration_ms(VAD_STREAMING_HANGOVER_MS, 512), 52);
        assert_eq!(frames_for_duration_ms(VAD_ONSET_MS, 512), 2);
    }

    #[test]
    fn duration_profiles_round_up_for_earshot_frames() {
        assert_eq!(frames_for_duration_ms(VAD_PREFILL_MS, 256), 29);
        assert_eq!(frames_for_duration_ms(VAD_OFFLINE_HANGOVER_MS, 256), 29);
        assert_eq!(frames_for_duration_ms(VAD_STREAMING_HANGOVER_MS, 256), 104);
        assert_eq!(frames_for_duration_ms(VAD_ONSET_MS, 256), 4);
    }
}
