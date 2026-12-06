use std::fmt;
use std::time::Duration;

use crate::InputDevice;

/// Faire un match sur [`Error::kind`] pour décider quoi faire ; journaliser `Display` pour l'expliquer.
#[derive(Debug, Clone)]
pub struct Error(Box<Inner>);

#[derive(Debug, Clone)]
struct Inner {
    kind: ErrorKind,
    device: Option<InputDevice>,
    elapsed: Option<Duration>,
    detail: Option<String>,
}

impl Error {
    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// Le périphérique concerné, s'il avait été résolu.
    pub fn device(&self) -> Option<&InputDevice> {
        self.0.device.as_ref()
    }

    /// Depuis combien de temps le flux tournait. `None` avant son démarrage, et
    /// pour les erreurs d'usage.
    pub fn elapsed(&self) -> Option<Duration> {
        self.0.elapsed
    }

    /// Le message propre à la plateforme, tel quel (un HRESULT WASAPI), ou le réglage demandé qui n'était pas pris en charge.
    pub fn detail(&self) -> Option<&str> {
        self.0.detail.as_deref()
    }

    pub(crate) fn new(kind: ErrorKind) -> Self {
        Self(Box::new(Inner {
            kind,
            device: None,
            elapsed: None,
            detail: None,
        }))
    }

    pub(crate) fn with_device(mut self, device: InputDevice) -> Self {
        self.0.device = Some(device);
        self
    }

    pub(crate) fn with_elapsed(mut self, elapsed: Duration) -> Self {
        self.0.elapsed = Some(elapsed);
        self
    }

    pub(crate) fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.0.detail = Some(detail.into());
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let device = self
            .0
            .device
            .as_ref()
            .filter(|_| self.0.kind.is_about_device());
        if let Some(device) = device {
            write!(f, "{} ({}) ", device.name, device.backend)?;
        }
        f.write_str(self.0.kind.describe(device.is_some()))?;
        if let Some(elapsed) = self.0.elapsed {
            write!(f, " {:.1} s into the stream", elapsed.as_secs_f64())?;
        }
        if let Some(detail) = &self.0.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

/// Ce qui n'a pas marché, et donc ce que l'application doit faire.
///
/// | Catégorie | Que faire |
/// |---|---|
/// | `DeviceUnavailable`, `DeviceBusy`, `OpenTimedOut` | Réessayer, ou laisser l'utilisateur choisir un autre périphérique. |
/// | `PermissionDenied` | Envoyer l'utilisateur vers les réglages de confidentialité du système, puis ouvrir un nouvel enregistreur. |
/// | `UnsupportedFormat`, `InvalidChannel` | Changer la [`RecorderConfig`](crate::RecorderConfig). |
/// | `NoAudio`, `DeviceLost`, `StreamInvalidated`, `Stalled`, `Backend` | Ouvrir un nouvel enregistreur ; celui-ci reste en échec. |
/// | `AlreadyRecording`, `NotRecording`, `StopFromSink`, `SinkStalled` | Un bogue de l'application. |
/// | `Processing` | Un bogue de cette bibliothèque ; à signaler. |
/// | `CloseTimedOut` | Rien à rétablir ; le journaliser. La plateforme peut garder le périphérique jusqu'à la fin du processus. |
/// | Tout le reste (l'enum est non exhaustive) | Traiter comme un enregistreur en échec. |
///
/// Un échec est signalé au gestionnaire d'échec, à chaque `start` suivant et à
/// l'[`EndReason::RecorderFailed`](crate::EndReason) de `stop`. Ne pas faire de match sur
/// [`Error::detail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    // Depuis `open`.
    /// Pas de tel périphérique, ou aucun périphérique d'entrée.
    DeviceUnavailable,
    /// Une autre application utilise le périphérique en exclusivité.
    DeviceBusy,
    /// L'accès au micro est coupé dans les réglages de confidentialité du système. Depuis
    /// `open`, ou pendant que l'enregistreur est ouvert si l'accès est révoqué.
    PermissionDenied,
    /// Un `sample_rate` ou un `frames_per_chunk` que la bibliothèque ne sait pas produire.
    UnsupportedFormat,
    /// `Channels::Only(n)` avec `n` hors de la plage du périphérique.
    InvalidChannel,
    /// La plateforme n'a pas fini d'ouvrir le périphérique à temps.
    OpenTimedOut,

    // Un enregistreur qui échoue. L'enregistreur reste en échec ; en ouvrir un nouveau.
    /// Le périphérique s'est ouvert mais n'a jamais livré d'audio.
    NoAudio,
    /// Le périphérique a disparu : débranché, désactivé, ou Bluetooth perdu.
    DeviceLost,
    /// Le flux ne peut pas tourner tel qu'il a été construit : sa configuration ou le périphérique
    /// par défaut a changé, ou le service audio a redémarré.
    StreamInvalidated,
    /// Le périphérique a cessé de livrer de l'audio sans erreur, ou le système
    /// s'est mis en veille pendant l'enregistrement.
    Stalled,
    /// Le sink a cessé de rendre la main et il est perdu.
    SinkStalled,
    /// Toute autre erreur de plateforme ; `detail` contient le message de la plateforme.
    Backend,
    /// Un échec de rééchantillonnage ou de découpage en trames. Un bogue de cette bibliothèque.
    Processing,

    // Mauvais usage et cycle de vie.
    /// `start` avant l'arrêt de l'enregistrement précédent.
    AlreadyRecording,
    /// `stop` sans enregistrement à arrêter.
    NotRecording,
    /// `stop` appelé depuis l'intérieur du sink ; l'appeler depuis un autre fil.
    StopFromSink,
    /// La plateforme n'a pas fini de détruire le flux à temps.
    CloseTimedOut,
}

impl ErrorKind {
    fn is_about_device(self) -> bool {
        !matches!(
            self,
            Self::SinkStalled
                | Self::Processing
                | Self::AlreadyRecording
                | Self::NotRecording
                | Self::StopFromSink
        )
    }

    /// Le niveau auquel est journalisé un enregistreur qui échoue avec cette catégorie : warn quand
    /// le périphérique, le système ou la plateforme a changé sous lui ; error quand le sink
    /// ou cette bibliothèque est en faute.
    pub(crate) fn failure_level(self) -> log::Level {
        match self {
            Self::NoAudio
            | Self::DeviceLost
            | Self::StreamInvalidated
            | Self::Stalled
            | Self::PermissionDenied
            | Self::Backend => log::Level::Warn,
            Self::SinkStalled | Self::Processing => log::Level::Error,
            // Jamais l'échec d'un enregistreur : depuis `open`, ou mauvais usage.
            Self::DeviceUnavailable
            | Self::DeviceBusy
            | Self::UnsupportedFormat
            | Self::InvalidChannel
            | Self::OpenTimedOut
            | Self::AlreadyRecording
            | Self::NotRecording
            | Self::StopFromSink
            | Self::CloseTimedOut => log::Level::Error,
        }
    }

    /// La formule qu'utilise `Display`, après le nom du périphérique s'il y en a un.
    fn describe(self, after_device: bool) -> &'static str {
        match (self, after_device) {
            (Self::DeviceUnavailable, true) => "is not available",
            (Self::DeviceUnavailable, false) => "no input device is available",
            (Self::DeviceBusy, true) => "is in use by another application",
            (Self::DeviceBusy, false) => "the input device is in use by another application",
            (Self::PermissionDenied, true) => "access was denied",
            (Self::PermissionDenied, false) => "microphone access was denied",
            (Self::UnsupportedFormat, true) => "cannot deliver the requested format",
            (Self::UnsupportedFormat, false) => "the requested format is not supported",
            (Self::InvalidChannel, true) => "has no such channel",
            (Self::InvalidChannel, false) => "the requested channel does not exist",
            (Self::OpenTimedOut, true) => "did not finish opening in time",
            (Self::OpenTimedOut, false) => "the input device did not finish opening in time",
            (Self::NoAudio, true) => "never delivered audio",
            (Self::NoAudio, false) => "the input device never delivered audio",
            (Self::DeviceLost, true) => "disconnected",
            (Self::DeviceLost, false) => "the input device disconnected",
            (Self::StreamInvalidated, true) => "stream was invalidated",
            (Self::StreamInvalidated, false) => "the input stream was invalidated",
            (Self::Stalled, true) => "stopped delivering audio",
            (Self::Stalled, false) => "the input device stopped delivering audio",
            (Self::SinkStalled, _) => "the sink stopped returning",
            (Self::Backend, true) => "reported an error",
            (Self::Backend, false) => "the audio backend reported an error",
            (Self::Processing, _) => "audio processing failed (a bug in voice-recorder)",
            (Self::AlreadyRecording, _) => "a recording is already active",
            (Self::NotRecording, _) => "there is no recording to stop",
            (Self::StopFromSink, _) => "stop cannot be called from inside the sink",
            (Self::CloseTimedOut, true) => "did not finish closing in time",
            (Self::CloseTimedOut, false) => "the input device did not finish closing in time",
        }
    }
}
