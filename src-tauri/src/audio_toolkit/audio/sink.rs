use std::sync::{mpsc, Arc};

use voice_recorder::{AudioChunk, Sink};

use crate::audio_toolkit::{
    audio::AudioVisualiser,
    constants,
    vad::{VadFrame, VoiceActivityDetector},
};

/// Comment filtrer les trames mono 16 kHz pendant une session d'enregistrement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VadPolicy {
    /// Contourne la VAD et transmet chaque trame.
    Disabled,
    /// Profil VAD actuel, réglé pour le hors ligne.
    Offline,
    /// Profil VAD avec une traîne après la parole plus longue, pour les modèles capables de streaming.
    Streaming,
}

/// Un seul moteur VAD, plus les deux durées de traîne de maintien que son
/// enveloppe de lissage doit utiliser. Les politiques hors ligne et streaming ne
/// sont jamais actives en même temps : un seul détecteur est donc reconfiguré à
/// chaque enregistrement, plutôt que de garder deux moteurs résidents.
pub struct CaptureVad {
    detector: Box<dyn VoiceActivityDetector>,
    offline_hangover_frames: usize,
    streaming_hangover_frames: usize,
}

impl CaptureVad {
    pub fn new(
        detector: Box<dyn VoiceActivityDetector>,
        offline_hangover_frames: usize,
        streaming_hangover_frames: usize,
    ) -> Self {
        assert!(
            detector.frame_samples() > 0,
            "VAD frame size must be non-zero"
        );
        Self {
            detector,
            offline_hangover_frames,
            streaming_hangover_frames,
        }
    }

    /// Échantillons par trame du détecteur ; l'enregistreur livre des morceaux de cette taille.
    pub fn frame_samples(&self) -> usize {
        self.detector.frame_samples()
    }

    /// Traîne de maintien après la parole (en trames du détecteur) pour la politique donnée.
    /// `Disabled` n'atteint jamais le détecteur, donc il prend la valeur hors ligne.
    fn hangover_for(&self, policy: VadPolicy) -> usize {
        match policy {
            VadPolicy::Streaming => self.streaming_hangover_frames,
            VadPolicy::Offline | VadPolicy::Disabled => self.offline_hangover_frames,
        }
    }
}

/// Reçoit les niveaux du spectre pour la barre d'enregistrement.
pub type LevelCallback = Arc<dyn Fn(Vec<f32>) + Send + Sync + 'static>;
/// Reçoit, dans l'ordre, chaque trame mono 16 kHz qui passe la politique VAD de
/// l'enregistrement. Sert à alimenter la transcription en direct au fil de l'audio.
pub type AudioFrameCallback = Arc<dyn Fn(&[f32]) + Send + Sync + 'static>;

/// Ce que rend un enregistrement terminé.
pub struct CapturedAudio {
    /// Échantillons mono 16 kHz qui ont passé la politique VAD.
    pub samples: Vec<f32>,
    /// Chaque échantillon reçu (avant VAD) valait exactement zéro, par exemple un micro coupé.
    /// False quand aucun audio n'est arrivé.
    pub input_silent: bool,
    /// Le détecteur emprunté par l'enregistrement, pour le suivant.
    pub vad: CaptureVad,
}

/// Le consommateur, pour un enregistrement, de l'audio mono 16 kHz venant de
/// voice-recorder. Tourne sur le thread de livraison de l'enregistreur, jamais sur
/// le thread audio temps réel, donc il peut exécuter la VAD directement. Les
/// morceaux font exactement une trame VAD.
pub struct CaptureSink {
    vad: CaptureVad,
    policy: VadPolicy,
    visualizer: AudioVisualiser,
    on_levels: LevelCallback,
    on_audio: AudioFrameCallback,
    /// Signalé au premier morceau : le périphérique livre de l'audio. Le silence
    /// compte ; être prêt ne veut pas dire parler.
    ready: Option<mpsc::Sender<()>>,
    samples: Vec<f32>,
    heard_sound: bool,
}

/// Fenêtre du spectre à 16 kHz : 32 ms, proche du rafraîchissement d'environ 30 Hz de la barre.
const VISUALIZER_WINDOW: usize = 512;
const VISUALIZER_BUCKETS: usize = 16;

impl CaptureSink {
    /// Un sink pour un enregistrement. Réinitialise le détecteur et applique la
    /// traîne de maintien de la politique, pour qu'aucun état ne reste de l'enregistrement précédent.
    pub fn new(
        mut vad: CaptureVad,
        policy: VadPolicy,
        on_levels: LevelCallback,
        on_audio: AudioFrameCallback,
        ready: mpsc::Sender<()>,
    ) -> Self {
        if policy != VadPolicy::Disabled {
            let hangover = vad.hangover_for(policy);
            vad.detector.set_hangover_frames(hangover);
            vad.detector.reset();
        }
        Self {
            vad,
            policy,
            visualizer: AudioVisualiser::new(
                constants::WHISPER_SAMPLE_RATE,
                VISUALIZER_WINDOW,
                VISUALIZER_BUCKETS,
                400.0,
                4000.0,
            ),
            on_levels,
            on_audio,
            ready: Some(ready),
            samples: Vec::new(),
            heard_sound: false,
        }
    }

    /// Le détecteur, venant d'un sink qui n'a jamais enregistré (son démarrage a échoué).
    pub fn into_vad(self) -> CaptureVad {
        self.vad
    }

    /// Rend l'enregistrement et le détecteur. Journalise ce que la VAD retenait
    /// encore à l'arrêt de l'enregistrement.
    pub fn finish(self) -> CapturedAudio {
        // Diagnostic de l'audio encore retenu à l'arrêt de la capture ; il n'est
        // concluant dans aucun sens.
        if self.policy != VadPolicy::Disabled {
            if let Some(report) = self.vad.detector.tail_report() {
                log::debug!(
                    "VAD at stop: withheld tail {} frames (~{}ms, {} voiced), in_speech={}, onset_counter={}, hangover_counter={}",
                    report.withheld_frames,
                    report.withheld_frames * self.vad.frame_samples() * 1000
                        / constants::WHISPER_SAMPLE_RATE as usize,
                    report.withheld_voiced_frames,
                    report.in_speech,
                    report.onset_counter,
                    report.hangover_counter
                );
            }
        }
        CapturedAudio {
            samples: self.samples,
            // `ready` est consommé au premier morceau, donc `None` signifie que l'audio est arrivé.
            input_silent: self.ready.is_none() && !self.heard_sound,
            vad: self.vad,
        }
    }

    fn emit(samples: &mut Vec<f32>, on_audio: &AudioFrameCallback, frame: &[f32]) {
        samples.extend_from_slice(frame);
        on_audio(frame);
    }
}

impl Sink for CaptureSink {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
        if !self.heard_sound && !chunk.is_digital_silence() {
            self.heard_sound = true;
        }

        // Build de recette uniquement : une phrase de test en file d'attente remplace la pièce.
        #[cfg(feature = "recette")]
        let substituted = {
            let mut owned = chunk.samples.to_vec();
            crate::voice::recette::substitute(&mut owned[..chunk.valid_frames]);
            owned
        };
        #[cfg(feature = "recette")]
        let samples: &[f32] = &substituted;
        #[cfg(not(feature = "recette"))]
        let samples: &[f32] = chunk.samples;

        // Mono par construction : l'enregistreur mixe ou choisit un seul canal.
        let real = &samples[..chunk.valid_frames];
        if let Some(levels) = self.visualizer.feed(real) {
            (self.on_levels)(levels);
        }

        if self.policy == VadPolicy::Disabled {
            Self::emit(&mut self.samples, &self.on_audio, real);
            return;
        }

        // Le détecteur a besoin de trames entières : le dernier morceau entre donc avec
        // son bourrage de zéros ; au plus une trame de silence atteint l'enregistrement.
        match self
            .vad
            .detector
            .push_frame(samples)
            .unwrap_or(VadFrame::Speech(samples))
        {
            VadFrame::Speech(frame) => Self::emit(&mut self.samples, &self.on_audio, frame),
            VadFrame::Noise => {}
        }
    }
}

#[cfg(test)]
mod tests;
