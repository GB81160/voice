//! Capture du micro, sous Windows.
//!
//! Voice Recorder possède la voie audio temps réel. Il fournit aux applications l'audio
//! au format demandé, sur un fil ordinaire, et signale quand de l'audio
//! a été perdu ou que le flux s'est rompu.
//!
//! # Concepts
//!
//! - Un [`Recorder`] est un micro ouvert ; `start` et `stop` encadrent chaque
//!   enregistrement.
//! - Un [`Sink`] est le code de l'application qui reçoit l'audio de l'enregistrement en
//!   [`AudioChunk`] de taille fixe. `start` le prête à la bibliothèque et
//!   `stop` le rend.
//! - Erreurs : faire un match sur [`ErrorKind`] ; sa documentation dit quoi faire dans chaque cas.
//!
//! # Exemple
//!
//! ```no_run
//! use voice_recorder::{CollectingSink, Recorder, RecorderConfig};
//! use std::time::Duration;
//!
//! # fn main() -> Result<(), voice_recorder::Error> {
//! let recorder = Recorder::open_with_failure_handler(RecorderConfig::speech(), |error| {
//!     // Tourne sur un fil de la bibliothèque. `stop` rend quand même l'audio capturé jusque-là.
//!     eprintln!("microphone failed: {error}");
//! })?;
//!
//! recorder.start(CollectingSink::new())?;
//! std::thread::sleep(Duration::from_secs(5));
//!
//! let stopped = recorder.stop()?;
//! if !stopped.is_complete() {
//!     // Le micro a échoué ou de l'audio a été perdu. Ce qui a été capturé est toujours là.
//!     eprintln!("incomplete recording: {:?}", stopped.end_reason);
//! }
//! let samples = stopped.sink.into_samples();
//! # Ok(())
//! # }
//! ```

mod backend;
mod capture;
mod device;
mod error;
mod sink;
mod types;

#[cfg(feature = "test-backend")]
#[doc(hidden)]
pub mod testing;
#[cfg(test)]
mod tests;

pub use device::{InputDevice, Permission, list_input_devices, permission_status};
pub use error::{Error, ErrorKind};
pub use sink::{AudioChunk, CollectingSink, Sink};
pub use types::{Channels, EndReason, Format, RecorderConfig, RecorderInfo};

use std::fmt;

use backend::cpal::CpalBackend;
use capture::engine::{Engine, Timeouts};

/// Un micro ouvert, qui enregistre dans des sinks de type `S`. Possédé, `Send`,
/// `Sync`, sans durée de vie : à ranger dans une struct ou à partager avec un `Arc`.
///
/// Tous les enregistrements utilisent le même type de sink ; utiliser une enum ou `Box<dyn Sink>`
/// pour en avoir de plusieurs sortes.
///
/// Le libérer équivaut à `close`.
pub struct Recorder<S> {
    pub(crate) engine: Engine<S>,
}

impl<S: Sink> Recorder<S> {
    /// Ouvre le périphérique à son format système. L'audio peut mettre des secondes à arriver
    /// (Bluetooth) ; la première tranche reçue par le sink le signale. Un périphérique qui ne
    /// livre jamais rien échoue avec `NoAudio`.
    ///
    /// Sans gestionnaire d'échec, les échecs n'apparaissent qu'au `start` ou au
    /// `stop` suivant ; préférer [`open_with_failure_handler`](Self::open_with_failure_handler).
    pub fn open(config: RecorderConfig) -> Result<Self, Error> {
        Ok(Self {
            engine: Engine::open(CpalBackend::shared(), config, None, Timeouts::default())?,
        })
    }

    /// `open`, plus un gestionnaire appelé dès que cet enregistreur échoue.
    pub fn open_with_failure_handler(
        config: RecorderConfig,
        handler: impl FnOnce(Error) + Send + 'static,
    ) -> Result<Self, Error> {
        Ok(Self {
            engine: Engine::open(
                CpalBackend::shared(),
                config,
                Some(Box::new(handler)),
                Timeouts::default(),
            )?,
        })
    }

    /// Ce qui a été ouvert : le périphérique, le format auquel il tourne et le format
    /// que reçoit le sink.
    pub fn info(&self) -> &RecorderInfo {
        self.engine.info()
    }

    /// Démarre un enregistrement dans `sink`. N'attend jamais l'audio et ne touche jamais au
    /// périphérique. En cas d'erreur, le sink est rendu.
    pub fn start(&self, sink: S) -> Result<(), StartError<S>> {
        self.engine.start(sink)
    }

    /// Termine l'enregistrement et rend le sink, même après un échec ou une panique
    /// du sink ; `end_reason` dit ce qui l'a terminé. Un enregistrement qui s'est terminé de lui-même
    /// a quand même besoin de ce `stop` avant le `start` suivant.
    ///
    /// Erreurs : `NotRecording`, `StopFromSink` (l'enregistrement continue), ou le
    /// sink est perdu (en général `SinkStalled`).
    pub fn stop(&self) -> Result<Stopped<S>, Error> {
        self.engine.stop()
    }

    /// Ferme le micro. Un enregistrement actif est abandonné ; appeler `stop`
    /// d'abord pour le garder.
    pub fn close(self) -> Result<(), Error> {
        self.engine.shutdown()
    }
}

impl<S> Drop for Recorder<S> {
    fn drop(&mut self) {
        if let Err(error) = self.engine.shutdown() {
            log::warn!("closing the recorder on drop failed: {error}");
        }
    }
}

/// `start` a échoué. Le sink est rendu.
pub struct StartError<S> {
    /// `AlreadyRecording`, ou l'erreur avec laquelle l'enregistreur a échoué.
    pub error: Error,
    pub sink: S,
}

/// Pour les appelants qui n'ont pas besoin de récupérer le sink : `?` le libère.
impl<S> From<StartError<S>> for Error {
    fn from(e: StartError<S>) -> Error {
        e.error
    }
}

impl<S> fmt::Debug for StartError<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartError")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<S> fmt::Display for StartError<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot start recording: {}", self.error)
    }
}

impl<S> std::error::Error for StartError<S> {}

/// Ce que renvoie `stop` : le sink, ce qui a terminé l'enregistrement et ce qui a été perdu.
#[derive(Debug)]
pub struct Stopped<S> {
    pub sink: S,
    pub end_reason: EndReason,
    /// Trames perdues parce que le tampon circulaire était plein, en général à cause d'un sink lent.
    /// Comptées à la fréquence du périphérique, avant rééchantillonnage.
    pub dropped_frames: u64,
}

impl<S> Stopped<S> {
    /// `StopCalled` et aucune trame perdue.
    pub fn is_complete(&self) -> bool {
        matches!(self.end_reason, EndReason::StopCalled) && self.dropped_frames == 0
    }
}

// Les handles publics sont `Send`, et l'enregistreur est aussi `Sync`.
const _: () = {
    const fn assert_send<T: Send>() {}
    const fn assert_sync<T: Sync>() {}
    assert_send::<Recorder<CollectingSink>>();
    assert_sync::<Recorder<CollectingSink>>();
    assert_send::<Stopped<CollectingSink>>();
    assert_send::<StartError<CollectingSink>>();
    assert_send::<Error>();
};
