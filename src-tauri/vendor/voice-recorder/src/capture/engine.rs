//! Le moteur d'enregistrement : start, stop et close, sur trois fils.
//!
//! - périphérique : possède le flux de la plateforme et fait tourner le chien de garde. N'exécute
//!   jamais de code de l'application, donc peut toujours fermer le flux.
//! - livraison (`delivery.rs`) : vide le tampon circulaire et fait tourner le sink.
//! - notification : de courte durée, appelle une fois le gestionnaire d'échec.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle, ThreadId},
    time::{Duration, Instant},
};

use rtrb::RingBuffer;

use super::FrameResampler;
use super::delivery::{self, DeliveryCmd, DeliveryPipeline, panic_message};
use super::transport::{CaptureTransportState, Routing, write_input_to_ring};
use super::watchdog::{self, CheckTime, Watchdog};
use crate::backend::{Backend, BackendError, BackendErrorKind, InputData, InputStream};
use crate::{
    Channels, Error, ErrorKind, Format, InputDevice, Permission, RecorderConfig, RecorderInfo,
    Sink, StartError, Stopped,
};

/// Absorbe les blocages du consommateur.
const AUDIO_RING_SECONDS: usize = 2;

/// Les fréquences de sortie hors de cette plage donnent `UnsupportedFormat`.
const MIN_OUTPUT_RATE: u32 = 1_000;
const MAX_OUTPUT_RATE: u32 = 768_000;
/// Les tranches plus longues que ceci donnent `UnsupportedFormat`.
const MAX_CHUNK_SECONDS: usize = 10;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeouts {
    /// `open` attend ce délai que la plateforme construise et démarre le flux.
    pub open: Duration,
    /// `close` attend ce délai que la plateforme détruise le flux.
    pub close: Duration,
    /// `close` attend ce délai que le fil de livraison quitte le sink.
    pub delivery_exit: Duration,
    /// Un périphérique qui ne livre aucun audio pendant ce délai après `open` échoue avec
    /// `NoAudio`. Les périphériques Bluetooth peuvent mettre des secondes.
    pub no_audio: Duration,
    /// Un périphérique qui a livré de l'audio puis n'a fait aucun rappel pendant ce délai
    /// échoue avec `Stalled`.
    pub stall: Duration,
    /// Un fil de livraison (en général à cause d'un sink) qui ne progresse pas pendant ce
    /// délai fait échouer l'enregistreur avec `SinkStalled`.
    pub heartbeat: Duration,
    /// `stop` attend ce délai que le rappel acquitte la pause.
    pub pause_ack: Duration,
    /// L'échéance globale de `stop`. Dépasse `pause_ack`, donc un calage se voit en premier.
    pub stop: Duration,
    /// Fréquence à laquelle le chien de garde du fil du périphérique vérifie la progression.
    pub watchdog_tick: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            open: Duration::from_secs(10),
            close: Duration::from_secs(5),
            delivery_exit: Duration::from_secs(1),
            no_audio: Duration::from_secs(10),
            stall: Duration::from_secs(5),
            heartbeat: Duration::from_secs(10),
            pause_ack: Duration::from_secs(2),
            stop: Duration::from_secs(5),
            watchdog_tick: Duration::from_millis(50),
        }
    }
}

impl Timeouts {
    fn validate(&self) {
        assert!(
            self.stop > self.pause_ack,
            "stop's deadline must exceed the pause-acknowledgement bound"
        );
    }
}

/// État partagé par l'appelant, le rappel et les deux fils.
pub(crate) struct Shared {
    pub transport: CaptureTransportState,
    /// L'échec de l'enregistreur. Le premier qui écrit l'emporte ; jamais effacé.
    failure: OnceLock<Error>,
    /// Le périphérique ouvert, pour le contexte des erreurs.
    device: OnceLock<InputDevice>,
    /// Quand le flux a démarré, pour le contexte des erreurs.
    started_at: OnceLock<Instant>,
    /// Avancé par le fil de livraison à chaque tour de boucle et à chaque vidange.
    pub heartbeat: AtomicU64,
    /// Xruns de cet enregistrement : audio perdu par la plateforme avant le rappel.
    /// Journalisé au `stop`, non compté dans `dropped_frames`.
    pub xruns: AtomicU64,
    /// Quand l'enregistrement en cours a commencé ; `None` hors enregistrement.
    recording_since: Mutex<Option<Instant>>,
    /// Tenu pendant un échec sur suspension, pour que `stop` voie la coupure ou l'échec.
    pub(crate) watchdog_checked_at: Mutex<CheckTime>,
    device_tx: mpsc::Sender<DeviceMsg>,
}

impl Shared {
    fn new(device_tx: mpsc::Sender<DeviceMsg>) -> Self {
        Self {
            transport: CaptureTransportState::default(),
            failure: OnceLock::new(),
            device: OnceLock::new(),
            started_at: OnceLock::new(),
            heartbeat: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            recording_since: Mutex::new(None),
            watchdog_checked_at: Mutex::new(CheckTime::now()),
            device_tx,
        }
    }

    pub(super) fn recording_since(&self) -> Option<Instant> {
        *self.recording_since.lock().unwrap()
    }

    pub fn failure(&self) -> Option<Error> {
        self.failure.get().cloned()
    }

    /// Une erreur de catégorie `kind` qui porte le périphérique et le temps écoulé dans le flux.
    pub fn error(&self, kind: ErrorKind) -> Error {
        let mut error = Error::new(kind);
        if let Some(device) = self.device.get() {
            error = error.with_device(device.clone());
        }
        if let Some(started) = self.started_at.get() {
            error = error.with_elapsed(started.elapsed());
        }
        error
    }

    /// Fait échouer l'enregistreur, sauf s'il a déjà échoué. Renvoie l'échec de
    /// l'enregistreur : `error`, ou celui arrivé en premier. Ne journalise pas : la boucle du fil
    /// du périphérique journalise l'échec une seule fois, en détruisant le flux.
    pub fn fail(&self, error: Error) -> Error {
        if self.failure.set(error).is_ok() {
            let _ = self.device_tx.send(DeviceMsg::Failed);
        }
        self.failure.get().cloned().expect("failure was just set")
    }
}

enum DeviceMsg {
    /// Une erreur de plateforme venue du rappel d'erreur du flux.
    StreamError(BackendError),
    /// L'enregistreur a échoué ; destruction.
    Failed,
    /// Fermeture : destruction puis sortie.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenState {
    Pending,
    Done,
    /// `open` a renoncé à attendre ; un flux tardif doit se libérer lui-même.
    Cancelled,
}

type Handler = Box<dyn FnOnce(Error) + Send + 'static>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Idle,
    Recording,
    /// Un `stop` récupère l'enregistrement.
    Stopping,
}

struct Threads {
    device: JoinHandle<()>,
    /// Se déconnecte quand le fil du périphérique sort.
    device_exit: mpsc::Receiver<()>,
    delivery: JoinHandle<()>,
    /// Se déconnecte quand le fil de livraison sort.
    delivery_exit: mpsc::Receiver<()>,
    device_tx: mpsc::Sender<DeviceMsg>,
}

pub(crate) struct Engine<S> {
    pub(crate) shared: Arc<Shared>,
    backend: Arc<dyn Backend>,
    info: RecorderInfo,
    delivery_tx: mpsc::Sender<DeliveryCmd<S>>,
    /// Le fil qui fait tourner le sink, d'où `stop` ne peut pas fonctionner.
    delivery_thread: ThreadId,
    slot: Mutex<Slot>,
    threads: Mutex<Option<Threads>>,
    timeouts: Timeouts,
}

/// Ce que le fil du périphérique renvoie après une ouverture réussie.
struct Opened {
    info: RecorderInfo,
    pipeline: DeliveryPipeline,
}

impl<S: Sink> Engine<S> {
    pub fn open(
        backend: Arc<dyn Backend>,
        config: RecorderConfig,
        handler: Option<Handler>,
        timeouts: Timeouts,
    ) -> Result<Self, Error> {
        let opening = Instant::now();
        timeouts.validate();
        validate_request(&config)?;

        let (device_tx, device_rx) = mpsc::channel();
        let shared = Arc::new(Shared::new(device_tx.clone()));
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<Opened, Error>>(1);
        let open_state = Arc::new(Mutex::new(OpenState::Pending));
        let (device_exit_tx, device_exit) = mpsc::channel::<()>();

        let engine_backend = Arc::clone(&backend);
        let device = {
            let shared = Arc::clone(&shared);
            let open_state = Arc::clone(&open_state);
            let error_tx = device_tx.clone();
            thread::Builder::new()
                .name("voice-recorder-device".into())
                .spawn(move || {
                    let _exit = device_exit_tx;
                    let opened = open_stream(&*backend, &config, &shared, error_tx, &timeouts);
                    let mut state = open_state.lock().unwrap();
                    match opened {
                        Ok((stream, opened)) => {
                            if *state == OpenState::Cancelled {
                                drop(state);
                                log::warn!(
                                    "the platform finished opening a stream after open timed out; releasing it"
                                );
                                drop(stream);
                                log::debug!("released the late-opened stream");
                                return;
                            }
                            *state = OpenState::Done;
                            let _ = init_tx.send(Ok(opened));
                            drop(state);
                            run_device(&*backend, stream, shared, device_rx, timeouts, handler);
                        }
                        Err(error) => {
                            *state = OpenState::Done;
                            let _ = init_tx.send(Err(error));
                        }
                    }
                })
                .map_err(|e| {
                    Error::new(ErrorKind::Backend).with_detail(format!("cannot spawn a thread: {e}"))
                })?
        };

        let result = match init_rx.recv_timeout(timeouts.open) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut state = open_state.lock().unwrap();
                if *state == OpenState::Done {
                    // Terminé juste à l'expiration de l'attente.
                    drop(state);
                    init_rx.recv().expect("the device thread sent its result")
                } else {
                    *state = OpenState::Cancelled;
                    drop(state);
                    let error = shared.error(ErrorKind::OpenTimedOut).with_detail(format!(
                        "no result within {:.1} s",
                        timeouts.open.as_secs_f64()
                    ));
                    log::warn!(
                        "{error}; the opening thread is detached and will release the stream if the platform call ever completes"
                    );
                    return Err(error);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(Error::new(ErrorKind::Processing)
                .with_detail("the device thread exited during open")),
        };
        let Opened { info, pipeline } = match result {
            Ok(opened) => opened,
            Err(error) => {
                let _ = device.join();
                log::warn!("open failed: {error}");
                return Err(error);
            }
        };

        let (delivery_tx, delivery_rx) = mpsc::channel();
        let (delivery_exit_tx, delivery_exit) = mpsc::channel::<()>();
        let delivery = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("voice-recorder-delivery".into())
                .spawn(move || {
                    let _exit = delivery_exit_tx;
                    // Les paniques du sink sont rattrapées tranche par tranche, donc celle-ci est la nôtre.
                    let run = AssertUnwindSafe(|| delivery::run(pipeline, &shared, delivery_rx));
                    if let Err(payload) = catch_unwind(run) {
                        shared.fail(shared.error(ErrorKind::Processing).with_detail(format!(
                            "the delivery thread panicked: {}",
                            panic_message(&*payload)
                        )));
                    }
                })
        };
        let delivery = match delivery {
            Ok(delivery) => delivery,
            Err(e) => {
                let _ = device_tx.send(DeviceMsg::Close);
                return Err(shared
                    .error(ErrorKind::Backend)
                    .with_detail(format!("cannot spawn a thread: {e}")));
            }
        };

        let delivery_thread = delivery.thread().id();

        log::info!(
            "opened {} ({}) in {} ms at {} Hz, {} ch; delivering {} Hz, {} ch, {}-frame chunks",
            info.device.name,
            info.device.backend,
            opening.elapsed().as_millis(),
            info.device_format.sample_rate,
            info.device_format.channels,
            info.format.sample_rate,
            info.format.channels,
            info.frames_per_chunk
        );

        Ok(Self {
            shared,
            backend: engine_backend,
            info,
            delivery_tx,
            delivery_thread,
            slot: Mutex::new(Slot::Idle),
            threads: Mutex::new(Some(Threads {
                device,
                device_exit,
                delivery,
                delivery_exit,
                device_tx,
            })),
            timeouts,
        })
    }

    pub fn info(&self) -> &RecorderInfo {
        &self.info
    }

    pub fn start(&self, sink: S) -> Result<(), StartError<S>> {
        let mut slot = self.slot.lock().unwrap();
        if *slot != Slot::Idle {
            return Err(StartError {
                error: Error::new(ErrorKind::AlreadyRecording),
                sink,
            });
        }
        if let Some(error) = self.shared.failure() {
            return Err(StartError { error, sink });
        }
        // Révoqué alors que l'enregistreur est ouvert ; voir `denial_is_silent`.
        if self.backend.denial_is_silent() && self.backend.permission_status() == Permission::Denied
        {
            let error = self.shared.fail(permission_denied(
                self.shared.error(ErrorKind::PermissionDenied),
            ));
            return Err(StartError { error, sink });
        }
        if let Err(mpsc::SendError(cmd)) = self
            .delivery_tx
            .send(DeliveryCmd::Start(sink, Instant::now()))
        {
            let DeliveryCmd::Start(sink, _) = cmd else {
                unreachable!("the unsent command is the start just sent")
            };
            let error = self.shared.fail(
                self.shared
                    .error(ErrorKind::Processing)
                    .with_detail("the delivery thread exited"),
            );
            return Err(StartError { error, sink });
        }
        *slot = Slot::Recording;
        *self.shared.recording_since.lock().unwrap() = Some(Instant::now());
        Ok(())
    }

    pub fn stop(&self) -> Result<Stopped<S>, Error> {
        // Attendre ici le fil de livraison reviendrait à s'attendre soi-même.
        if thread::current().id() == self.delivery_thread {
            log::warn!("stop called from inside the sink; the recording continues");
            return Err(Error::new(ErrorKind::StopFromSink));
        }
        {
            let mut slot = self.slot.lock().unwrap();
            if *slot != Slot::Recording {
                return Err(Error::new(ErrorKind::NotRecording));
            }
            *slot = Slot::Stopping;
        }
        watchdog::fail_if_suspended(&self.shared, &self.timeouts);
        let result = self.collect();
        *self.shared.recording_since.lock().unwrap() = None;
        *self.slot.lock().unwrap() = Slot::Idle;
        result
    }

    fn collect(&self) -> Result<Stopped<S>, Error> {
        // Un sink calé retient l'enregistrement sur un fil qui ne répond plus.
        if let Some(error) = self.shared.failure()
            && error.kind() == ErrorKind::SinkStalled
        {
            return Err(error);
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        if self.delivery_tx.send(DeliveryCmd::Stop(reply_tx)).is_err() {
            return Err(self.shared.fail(
                self.shared
                    .error(ErrorKind::Processing)
                    .with_detail("the delivery thread exited"),
            ));
        }
        match reply_rx.recv_timeout(self.timeouts.stop) {
            Ok(stopped) => Ok(stopped),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let stalled = self
                    .shared
                    .error(ErrorKind::SinkStalled)
                    .with_detail(format!(
                        "stop did not complete within {:.1} s",
                        self.timeouts.stop.as_secs_f64()
                    ));
                let failure = self.shared.fail(stalled.clone());
                // La boucle journalise un premier échec ; cet enregistrement est perdu de toute façon.
                if failure.kind() != ErrorKind::SinkStalled {
                    log::error!("recording lost: {stalled}");
                }
                Err(failure)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(self.shared.failure().unwrap_or_else(|| {
                    self.shared.fail(
                        self.shared
                            .error(ErrorKind::Processing)
                            .with_detail("the delivery thread exited"),
                    )
                }))
            }
        }
    }
}

impl<S> Engine<S> {
    /// Fermeture : abandonne tout enregistrement, détruit le flux et attend (avec une limite)
    /// les deux fils. Idempotent.
    pub fn shutdown(&self) -> Result<(), Error> {
        let Some(threads) = self.threads.lock().unwrap().take() else {
            return Ok(());
        };
        let _ = self.delivery_tx.send(DeliveryCmd::Shutdown);
        let _ = threads.device_tx.send(DeviceMsg::Close);
        let current = thread::current().id();

        let result = match threads.device_exit.recv_timeout(self.timeouts.close) {
            Err(mpsc::RecvTimeoutError::Disconnected) | Ok(()) => {
                let _ = threads.device.join();
                Ok(())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let error = self
                    .shared
                    .error(ErrorKind::CloseTimedOut)
                    .with_detail(format!(
                        "the platform did not release the stream within {:.1} s",
                        self.timeouts.close.as_secs_f64()
                    ));
                log::warn!(
                    "{error}; the device thread is detached and the stream may stay open until the process exits"
                );
                Err(error)
            }
        };

        // Libéré depuis l'intérieur du sink : ne pas s'attendre soi-même.
        if threads.delivery.thread().id() == current {
            log::debug!("closed from inside the sink; the delivery thread exits after it returns");
        } else {
            match threads
                .delivery_exit
                .recv_timeout(self.timeouts.delivery_exit)
            {
                Err(mpsc::RecvTimeoutError::Disconnected) | Ok(()) => {
                    let _ = threads.delivery.join();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    log::warn!("the delivery thread is still inside the sink; it is detached")
                }
            }
        }
        if result.is_ok() {
            log::debug!("recorder closed");
        }
        result
    }
}

/// Vérifie ce qui peut l'être avant de connaître le périphérique.
fn validate_request(config: &RecorderConfig) -> Result<(), Error> {
    if let Some(rate) = config.sample_rate
        && !(MIN_OUTPUT_RATE..=MAX_OUTPUT_RATE).contains(&rate)
    {
        return Err(
            Error::new(ErrorKind::UnsupportedFormat).with_detail(format!(
                "sample_rate {rate} Hz is outside {MIN_OUTPUT_RATE}..={MAX_OUTPUT_RATE} Hz"
            )),
        );
    }
    if config.frames_per_chunk == Some(0) {
        return Err(Error::new(ErrorKind::UnsupportedFormat)
            .with_detail("frames_per_chunk must be at least 1"));
    }
    Ok(())
}

/// La tranche par défaut : environ 10 ms.
fn default_frames_per_chunk(sample_rate: u32) -> usize {
    ((sample_rate as usize + 50) / 100).max(1)
}

/// Ajoute au message de la plateforme l'endroit où accorder l'accès.
fn permission_denied(error: Error) -> Error {
    let hint = "microphone access is denied for desktop apps (Settings > Privacy & security > Microphone: \
         \"Microphone access\", \"Let apps access your microphone\", and \"Let desktop apps access \
         your microphone\" must all be on)";
    let detail = match error.detail() {
        Some(platform) => format!("{hint}: {platform}"),
        None => hint.to_owned(),
    };
    error.with_detail(detail)
}

/// Convertit une erreur de plateforme survenue pendant l'ouverture ou l'énumération des périphériques.
pub(crate) fn open_error(error: BackendError, device: Option<&InputDevice>) -> Error {
    let kind = match error.kind {
        BackendErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
        BackendErrorKind::DeviceNotAvailable => ErrorKind::DeviceUnavailable,
        BackendErrorKind::DeviceBusy => ErrorKind::DeviceBusy,
        _ => ErrorKind::Backend,
    };
    let mut error = Error::new(kind).with_detail(error.message.into_owned());
    if let Some(device) = device {
        error = error.with_device(device.clone());
    }
    if kind == ErrorKind::PermissionDenied {
        error = permission_denied(error);
    }
    error
}

/// Convertit une erreur de plateforme signalée pendant que le flux tourne.
fn runtime_error(backend: &dyn Backend, shared: &Shared, error: BackendError) -> Error {
    let kind = match error.kind {
        BackendErrorKind::DeviceNotAvailable => ErrorKind::DeviceLost,
        BackendErrorKind::StreamInvalidated | BackendErrorKind::DeviceChanged => {
            ErrorKind::StreamInvalidated
        }
        BackendErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
        _ => ErrorKind::Backend,
    };
    // WASAPI fait échouer un flux révoqué avec le code de débranchement ; seul celui-ci est réétiqueté.
    let kind = if kind == ErrorKind::DeviceLost
        && !backend.denial_is_silent()
        && backend.permission_status() == Permission::Denied
    {
        ErrorKind::PermissionDenied
    } else {
        kind
    };
    let error = shared.error(kind).with_detail(error.message.into_owned());
    if kind == ErrorKind::PermissionDenied {
        permission_denied(error)
    } else {
        error
    }
}

/// Tourne sur le fil du périphérique : résout le périphérique, construit la chaîne de traitement
/// et démarre le flux.
fn open_stream(
    backend: &dyn Backend,
    config: &RecorderConfig,
    shared: &Arc<Shared>,
    error_tx: mpsc::Sender<DeviceMsg>,
    timeouts: &Timeouts,
) -> Result<(Box<dyn InputStream>, Opened), Error> {
    let device = backend
        .open_device(config.device.as_deref())
        .map_err(|e| open_error(e, None))?;
    let info = device.info().clone();
    let _ = shared.device.set(info.clone());
    // Voir `denial_is_silent`.
    if backend.denial_is_silent() && backend.permission_status() == Permission::Denied {
        return Err(permission_denied(shared.error(ErrorKind::PermissionDenied)));
    }
    let device_format = device.format();
    let channels = device_format.channels as usize;
    let in_rate = device_format.sample_rate;
    if channels == 0 || in_rate == 0 {
        return Err(shared.error(ErrorKind::Backend).with_detail(format!(
            "the device reports {channels} channels at {in_rate} Hz"
        )));
    }

    let routing = match config.channels {
        Channels::All => Routing::All,
        Channels::MixToMono => Routing::MixToMono,
        Channels::Only(n) if (n as usize) < channels => Routing::Only(n as usize),
        Channels::Only(n) => {
            return Err(shared.error(ErrorKind::InvalidChannel).with_detail(format!(
                "channel {n} requested; the device has {channels} (numbered from 0)"
            )));
        }
    };
    let k = routing.output_channels(channels);
    let out_rate = config.sample_rate.unwrap_or(in_rate);
    let frames_per_chunk = config
        .frames_per_chunk
        .unwrap_or_else(|| default_frames_per_chunk(out_rate));
    if frames_per_chunk > out_rate as usize * MAX_CHUNK_SECONDS {
        return Err(shared.error(ErrorKind::UnsupportedFormat).with_detail(format!(
            "frames_per_chunk {frames_per_chunk} is more than {MAX_CHUNK_SECONDS} s at {out_rate} Hz"
        )));
    }
    let resampler = FrameResampler::new(in_rate as usize, out_rate as usize, frames_per_chunk, k)
        .map_err(|e| {
        shared
            .error(ErrorKind::UnsupportedFormat)
            .with_detail(format!(
                "cannot resample {in_rate} Hz to {out_rate} Hz: {e}"
            ))
    })?;

    // Des trames entières de K échantillons, pour que lectures et écritures restent alignées au bouclage.
    let ring_capacity = in_rate as usize * AUDIO_RING_SECONDS * k;
    let (mut producer, mut consumer) = RingBuffer::new(ring_capacity);

    // Force le chargement des pages du tampon circulaire avant que le rappel ne tourne.
    {
        let chunk = producer
            .write_chunk(ring_capacity)
            .expect("new audio ring has its full capacity available");
        chunk.commit_all();
    }
    {
        let chunk = consumer
            .read_chunk(ring_capacity)
            .expect("pre-filled audio ring is readable");
        chunk.commit_all();
    }

    let callback_shared = Arc::clone(shared);
    let data = move |data: InputData<'_>| {
        let producer = &mut producer;
        let transport = &callback_shared.transport;
        match data {
            InputData::U8(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::I8(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::U16(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::I16(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::U24(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::I24(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::U32(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::I32(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::U64(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::I64(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::F32(d) => write_input_to_ring(d, channels, routing, producer, transport),
            InputData::F64(d) => write_input_to_ring(d, channels, routing, producer, transport),
        }
    };
    let error_shared = Arc::clone(shared);
    let error = move |error: BackendError| {
        // Peut tourner sur le fil audio : compte les erreurs dont le flux se remet, envoie les autres.
        if error.kind.stream_survives() {
            // WASAPI signale une discontinuité avant tout audio ; rien ne manque.
            let delivered = error_shared.transport.callbacks.load(Ordering::Relaxed) > 0;
            if error.kind == BackendErrorKind::Xrun && delivered {
                error_shared.xruns.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            let _ = error_tx.send(DeviceMsg::StreamError(error));
        }
    };

    let started = Instant::now();
    let stream = device
        .start(Box::new(data), Box::new(error))
        .map_err(|e| open_error(e, Some(&info)))?;
    let _ = shared.started_at.set(Instant::now());
    log::debug!("stream built and started in {:?}", started.elapsed());

    let format = Format {
        sample_rate: out_rate,
        channels: k as u16,
    };
    Ok((
        stream,
        Opened {
            info: RecorderInfo {
                device: info,
                device_format: Format {
                    sample_rate: in_rate,
                    channels: device_format.channels,
                },
                format,
                frames_per_chunk,
            },
            pipeline: DeliveryPipeline {
                consumer,
                resampler,
                in_sample_rate: in_rate,
                channels: k,
                out_sample_rate: out_rate,
                pause_ack_timeout: timeouts.pause_ack,
            },
        },
    ))
}

/// Le fil du périphérique après une ouverture réussie.
fn run_device(
    backend: &dyn Backend,
    stream: Box<dyn InputStream>,
    shared: Arc<Shared>,
    device_rx: mpsc::Receiver<DeviceMsg>,
    timeouts: Timeouts,
    mut handler: Option<Handler>,
) {
    let mut stream = Some(stream);
    let supervise = AssertUnwindSafe(|| {
        supervise(
            backend,
            &mut stream,
            &shared,
            &device_rx,
            &timeouts,
            &mut handler,
        )
    });
    let Err(payload) = catch_unwind(supervise) else {
        return;
    };
    // Le chien de garde est mort avec lui, donc échec immédiat.
    let first = shared.failure().is_none();
    let error = shared.fail(shared.error(ErrorKind::Processing).with_detail(format!(
        "the device thread panicked: {}",
        panic_message(&*payload)
    )));
    // Un flux vivant signifie que la boucle n'avait pas encore journalisé d'échec antérieur.
    if first || stream.is_some() {
        log::error!("recorder failed: {error}");
    }
    if catch_unwind(AssertUnwindSafe(|| teardown(&mut stream))).is_err() {
        log::error!("releasing the stream panicked");
    }
    if let Some(handler) = handler.take() {
        notify(handler, error);
    }
}

/// La boucle du fil du périphérique, jusqu'à la fermeture.
fn supervise(
    backend: &dyn Backend,
    stream: &mut Option<Box<dyn InputStream>>,
    shared: &Shared,
    device_rx: &mpsc::Receiver<DeviceMsg>,
    timeouts: &Timeouts,
    handler: &mut Option<Handler>,
) {
    let mut watchdog = Watchdog::new(shared);
    loop {
        match device_rx.recv_timeout(timeouts.watchdog_tick) {
            Ok(DeviceMsg::StreamError(error)) => {
                if stream.is_some() {
                    let error = runtime_error(backend, shared, error);
                    shared.fail(error);
                }
            }
            Ok(DeviceMsg::Failed) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(DeviceMsg::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                teardown(stream);
                return;
            }
        }

        if stream.is_some() && shared.failure.get().is_none() {
            watchdog.check(shared, timeouts);
        }

        if let Some(open) = stream.as_mut()
            && shared.failure.get().is_none()
            && let Err(error) = open.check_device()
        {
            shared.fail(runtime_error(backend, shared, error));
        }

        if let Some(error) = shared.failure()
            && stream.is_some()
        {
            log::log!(error.kind().failure_level(), "recorder failed: {error}");
            teardown(stream);
            if let Some(handler) = handler.take() {
                notify(handler, error);
            }
        }
    }
}

fn teardown(stream: &mut Option<Box<dyn InputStream>>) {
    if let Some(stream) = stream.take() {
        let started = Instant::now();
        drop(stream);
        log::debug!("stream released in {:?}", started.elapsed());
    }
}

/// Appelle le gestionnaire sur son propre fil, pour qu'un gestionnaire lent ne retarde rien d'autre.
fn notify(handler: Handler, error: Error) {
    let spawned = thread::Builder::new()
        .name("voice-recorder-notify".into())
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(move || handler(error)));
            if result.is_err() {
                log::error!("the failure handler panicked");
            }
        });
    if let Err(e) = spawned {
        log::error!("cannot spawn the failure notification thread: {e}");
    }
}
