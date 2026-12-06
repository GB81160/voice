//! Décodage par tronçons des audios longs, partagé par un enregistrement en direct et
//! un extrait par lot : les deux coupent le même audio aux mêmes pauses et le décodent pareil.

use std::time::Instant;

use log::info;
use transcribe_cpp::Transcript;

use super::{RunSetup, TranscriptionManager};
use crate::audio_toolkit::chunking::Chunker;
use crate::engine_supervisor::{CancelMark, EngineError, LoadedInfo};
use crate::language_detection::Plan;
use crate::managers::audio::create_detector;
use crate::settings::{AppSettings, VadBackend};

/// Comment les runs d'un décodage par tronçons sont configurés : connu d'avance (un
/// extrait entier), ou dès que l'audio du premier tronçon permet de choisir la langue (un enregistrement en direct).
pub(super) enum ChunkSetup {
    Ready(Box<RunSetup>),
    Pending(Box<PendingSetup>),
}

/// Ce à partir de quoi la configuration d'un décodage par tronçons est résolue.
pub(super) struct PendingSetup {
    pub plan: Plan,
    pub info: LoadedInfo,
    pub settings: AppSettings,
}

impl ChunkSetup {
    /// La configuration, en résolvant une configuration en attente avec `audio`.
    fn resolve(&mut self, tm: &TranscriptionManager, audio: &[f32]) -> &RunSetup {
        if let Self::Pending(pending) = self {
            let setup = tm.setup_for(&pending.info, &pending.settings, &pending.plan, audio);
            *self = Self::Ready(Box::new(setup));
        }
        match self {
            Self::Ready(setup) => setup,
            Self::Pending(_) => unreachable!("resolved above"),
        }
    }
}

/// Coupe l'audio aux pauses à mesure qu'il arrive et décode chaque tronçon dès que sa
/// coupure est certaine : un enregistrement n'a donc plus que son dernier tronçon à l'arrêt.
pub(super) struct ChunkedDecode<'a> {
    tm: &'a TranscriptionManager,
    /// Les runs de tous les tronçons s'arrêtent avec une seule annulation.
    mark: CancelMark,
    setup: ChunkSetup,
    model_id: String,
    chunker: Chunker,
    transcripts: Vec<Transcript>,
    /// Le premier run qui a échoué ou a été annulé ; plus rien n'est décodé
    /// après lui.
    failure: Option<EngineError>,
}

impl<'a> ChunkedDecode<'a> {
    pub(super) fn new(
        tm: &'a TranscriptionManager,
        mark: CancelMark,
        setup: ChunkSetup,
        model_id: &str,
        backend: VadBackend,
    ) -> Self {
        // Le VAD n'est chargé que si l'audio s'avère assez long pour être coupé.
        let app_handle = tm.app_handle.clone();
        Self {
            tm,
            mark,
            setup,
            model_id: model_id.to_string(),
            chunker: Chunker::new(Box::new(move || create_detector(backend, &app_handle))),
            transcripts: Vec::new(),
            failure: None,
        }
    }

    /// Les tronçons d'un extrait entier, décodés dans l'ordre, et la configuration avec laquelle ils ont tourné.
    pub(super) fn decode_clip(
        tm: &'a TranscriptionManager,
        mark: CancelMark,
        setup: ChunkSetup,
        audio: Vec<f32>,
        model_id: &str,
        backend: VadBackend,
    ) -> Result<(Vec<Transcript>, RunSetup), EngineError> {
        let mut decode = Self::new(tm, mark, setup, model_id, backend);
        decode.push(audio);
        decode.finish()
    }

    /// Échantillons poussés jusqu'ici.
    pub(super) fn samples(&self) -> usize {
        self.chunker.samples()
    }

    /// Tronçons décodés jusqu'ici.
    pub(super) fn decoded(&self) -> usize {
        self.transcripts.len()
    }

    /// Indique si un échec a déjà mis fin au décodage ; [`finish`](Self::finish)
    /// le signale.
    pub(super) fn failed(&self) -> bool {
        self.failure.is_some()
    }

    /// Ajoute de l'audio, en décodant chaque tronçon qu'il rend certain.
    pub(super) fn push(&mut self, pcm: Vec<f32>) {
        if self.failure.is_some() {
            return;
        }
        let chunks = self.chunker.push(pcm);
        self.decode(chunks);
    }

    /// Décode ce qui reste. La transcription de chaque tronçon dans l'ordre et la
    /// configuration avec laquelle ils ont tourné, ou le run qui a échoué ou a été annulé.
    pub(super) fn finish(mut self) -> Result<(Vec<Transcript>, RunSetup), EngineError> {
        if self.failure.is_none() {
            let chunks = self.chunker.finish();
            self.decode(chunks);
        }
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        if self.transcripts.len() > 1 {
            info!(
                "Decoded {:.1}s of audio in {} chunks",
                self.samples() as f64 / 16_000.0,
                self.transcripts.len()
            );
        }
        // Même sans aucun tronçon (pas d'audio), il faut une configuration pour terminer.
        self.setup.resolve(self.tm, &[]);
        let ChunkSetup::Ready(setup) = self.setup else {
            unreachable!("resolved above")
        };
        Ok((self.transcripts, *setup))
    }

    fn decode(&mut self, chunks: Vec<Vec<f32>>) {
        for chunk in chunks {
            if self.failure.is_some() {
                return;
            }
            // Le premier tronçon choisit la langue de tous les tronçons.
            let run_options = self.setup.resolve(self.tm, &chunk).run_options.clone();
            let audio_secs = chunk.len() as f64 / 16_000.0;
            let started = Instant::now();
            match self
                .tm
                .run_batch(self.mark, chunk, &run_options, &self.model_id)
            {
                Ok(transcript) => {
                    self.transcripts.push(transcript);
                    // Facteur temps réel : secondes d'audio décodées par seconde de temps
                    // réel écoulé. Avec un plancher, pour qu'un décodage quasi instantané donne
                    // un facteur élevé plutôt que l'infini.
                    let elapsed_secs = started.elapsed().as_secs_f64().max(1e-6);
                    info!(
                        "Decoded long-form chunk {} ({:.1}s of audio) in {:.2}s ({:.0}x real time)",
                        self.transcripts.len(),
                        audio_secs,
                        elapsed_secs,
                        audio_secs / elapsed_secs
                    );
                }
                Err(e) => {
                    info!("Chunk decoding stopped: {}", e);
                    self.failure = Some(e);
                }
            }
        }
    }
}
