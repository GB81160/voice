use crate::{Error, InputDevice};

/// Quel périphérique ouvrir et ce que reçoit le sink. Le périphérique tourne toujours à
/// son format système ; `RecorderConfig::default()` livre l'audio du périphérique par défaut
/// sans changement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecorderConfig {
    /// Un `InputDevice::id` tiré de `list_input_devices`. `None` ouvre le
    /// périphérique par défaut du système.
    pub device: Option<String>,
    /// La fréquence que reçoit le sink. `None` garde la fréquence du périphérique, sans
    /// rééchantillonnage.
    pub sample_rate: Option<u32>,
    /// Les canaux que reçoit le sink. Par défaut : tous.
    pub channels: Channels,
    /// Trames par appel à `process_chunk` (un échantillon par canal). `None` vaut
    /// environ 10 ms ; à fixer quand le sink a besoin d'une taille fixe, comme un VAD.
    pub frames_per_chunk: Option<usize>,
}

impl RecorderConfig {
    /// 16 kHz mono, tranches de 30 ms : l'entrée habituelle d'un ASR.
    pub fn speech() -> Self {
        Self {
            device: None,
            sample_rate: Some(16_000),
            channels: Channels::MixToMono,
            frames_per_chunk: Some(480),
        }
    }
}

/// Les canaux que reçoit le sink.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Channels {
    /// Tous les canaux du périphérique, entrelacés.
    #[default]
    All,
    /// Moyenne de tous les canaux du périphérique.
    MixToMono,
    /// Un canal, numéroté à partir de zéro.
    Only(u16),
}

/// Une fréquence d'échantillonnage et un nombre de canaux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub sample_rate: u32,
    pub channels: u16,
}

/// Ce qu'un enregistreur a ouvert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderInfo {
    pub device: InputDevice,
    pub device_format: Format,
    /// Ce que reçoit le sink.
    pub format: Format,
    /// Le `frames_per_chunk` demandé, ou la valeur par défaut résolue d'environ 10 ms.
    pub frames_per_chunk: usize,
}

/// Ce qui a terminé un enregistrement.
#[derive(Debug, Clone)]
pub enum EndReason {
    StopCalled,
    /// L'enregistreur a échoué ; l'audio jusqu'à l'échec a été livré.
    RecorderFailed(Error),
    /// Le sink a paniqué ; porte le message de panique. L'enregistreur va bien.
    SinkPanicked(String),
}
