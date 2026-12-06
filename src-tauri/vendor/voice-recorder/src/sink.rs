/// Code de l'application qui reçoit l'audio de la bibliothèque.
///
/// Appelé sur le fil de livraison, jamais sur le fil audio temps réel. Règles :
///
/// - **Rendre la main vite.** Un sink lent perd de l'audio (`Stopped::dropped_frames`) ;
///   un sink qui ne rend jamais la main fait échouer l'enregistreur avec `SinkStalled`, et le
///   sink est perdu.
/// - **Le sink revient.** `Recorder::stop` le rend, même après une panique.
/// - **Les erreurs appartiennent à l'application.** Un sink note ses propres erreurs. Une panique
///   termine l'enregistrement avec `EndReason::SinkPanicked` (exige `panic = "unwind"`).
///
/// Le premier appel à `process_chunk` d'un enregistrement signifie que l'audio arrive.
pub trait Sink: Send + 'static {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>);
}

/// Permet à un enregistreur de prendre un `Box<dyn Sink>`.
impl<S: Sink + ?Sized> Sink for Box<S> {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        (**self).process_chunk(chunk);
    }
}

/// Exactement `frames_per_chunk` trames d'audio entrelacé.
#[derive(Debug, Clone, Copy)]
pub struct AudioChunk<'a> {
    /// Échantillons entrelacés, de longueur `frames_per_chunk * channels`.
    pub samples: &'a [f32],
    pub sample_rate: u32,
    pub channels: u16,
    /// Trames d'audio réel. Égal à `frames_per_chunk`, sauf dans la dernière
    /// tranche, dont le reste est un remplissage de zéros.
    pub valid_frames: usize,
}

impl AudioChunk<'_> {
    /// Chaque échantillon réel vaut exactement zéro. Une suite de tranches pareilles signale en général
    /// un micro coupé ou refusé, ou un casque branché sur un autre appareil.
    pub fn is_digital_silence(&self) -> bool {
        let real = self.valid_frames * self.channels as usize;
        self.samples[..real].iter().all(|&s| s == 0.0)
    }
}

/// Recueille en mémoire l'audio réel d'un enregistrement (remplissage exclu).
#[derive(Debug, Default)]
pub struct CollectingSink {
    samples: Vec<f32>,
}

impl CollectingSink {
    pub fn new() -> Self {
        Self::default()
    }

    /// Les échantillons entrelacés recueillis.
    pub fn into_samples(self) -> Vec<f32> {
        self.samples
    }
}

impl Sink for CollectingSink {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        let real = chunk.valid_frames * chunk.channels as usize;
        self.samples.extend_from_slice(&chunk.samples[..real]);
    }
}
