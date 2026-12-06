//! Un backend déterministe pour les tests. Le fil de test joue le rôle du fil audio
//! de la plateforme : [`FakeBackend::push`] appelle directement le rappel de données du flux
//! en cours, donc un test décide exactement quand arrive chaque bloc.

use std::sync::{Arc, Condvar, Mutex};

use super::{
    Backend, BackendError, BackendErrorKind, DataCallback, DeviceFormat, ErrorCallback,
    InputSample, InputStream, OpenDevice,
};
use crate::{InputDevice, Permission};

/// Un faux périphérique. Les clones partagent l'état, donc un test garde un clone pour piloter le
/// flux qu'un enregistreur a ouvert.
#[derive(Clone)]
pub(crate) struct FakeBackend {
    shared: Arc<Shared>,
}

struct Shared {
    device: InputDevice,
    format: DeviceFormat,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Les rappels du flux en cours. `None` quand aucun flux ne tourne.
    stream: Option<(DataCallback, ErrorCallback)>,
    next_open_error: Option<BackendError>,
    streams_started: usize,
    /// Fait bloquer le prochain `start` jusqu'à l'ouverture de la barrière.
    start_gate: Option<Gate>,
    /// Fait bloquer la destruction du flux jusqu'à l'ouverture de la barrière.
    teardown_gate: Option<Gate>,
    /// `None` se lit comme `Granted`.
    permission: Option<Permission>,
    /// Se comporte comme WASAPI (le refus fait échouer le flux) plutôt que comme un backend
    /// où le refus livre du silence.
    denial_fails_stream: bool,
    /// Le périphérique a disparu, mais le flux continue de tourner : `check_device`
    /// le signale.
    removed: bool,
    /// `check_device` panique, comme le ferait un bogue de backend.
    check_panics: bool,
}

/// Retient un appel à la plateforme jusqu'à son ouverture, comme un pilote qui se bloque.
#[derive(Clone, Debug, Default)]
pub(crate) struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    pub fn open(&self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_all();
    }

    pub fn wait(&self) {
        let mut open = self.0.0.lock().unwrap();
        while !*open {
            open = self.0.1.wait(open).unwrap();
        }
    }
}

impl FakeBackend {
    pub fn new(format: DeviceFormat) -> Self {
        Self {
            shared: Arc::new(Shared {
                device: InputDevice {
                    id: "fake:mic".into(),
                    name: "Fake Mic".into(),
                    occurrence: 0,
                    backend: "Fake".into(),
                    is_default: true,
                    id_is_stable: true,
                    channels: Some(format.channels),
                },
                format,
                state: Mutex::default(),
            }),
        }
    }

    /// Livre un bloc de rappel au flux en cours, sur ce fil.
    /// Renvoie false si aucun flux ne tourne.
    pub fn push<T: InputSample>(&self, samples: &[T]) -> bool {
        match &mut self.shared.state.lock().unwrap().stream {
            Some((data, _)) => {
                data(T::wrap(samples));
                true
            }
            None => false,
        }
    }

    /// Signale une erreur de flux, comme le ferait le rappel d'erreur de la plateforme.
    /// Renvoie false si aucun flux ne tourne.
    pub fn report_error(&self, error: BackendError) -> bool {
        match &mut self.shared.state.lock().unwrap().stream {
            Some((_, report)) => {
                report(error);
                true
            }
            None => false,
        }
    }

    /// Fait échouer le prochain `open_device` avec `error`.
    pub fn fail_next_open(&self, error: BackendError) {
        self.shared.state.lock().unwrap().next_open_error = Some(error);
    }

    /// Fait bloquer le prochain démarrage de flux jusqu'à l'ouverture de la barrière renvoyée.
    pub fn hang_next_start(&self) -> Gate {
        let gate = Gate::default();
        self.shared.state.lock().unwrap().start_gate = Some(gate.clone());
        gate
    }

    /// Fait bloquer la destruction du flux jusqu'à l'ouverture de la barrière renvoyée.
    pub fn hang_teardown(&self) -> Gate {
        let gate = Gate::default();
        self.shared.state.lock().unwrap().teardown_gate = Some(gate.clone());
        gate
    }

    pub fn set_permission(&self, permission: Permission) {
        self.shared.state.lock().unwrap().permission = Some(permission);
    }

    pub fn set_denial_fails_stream(&self) {
        self.shared.state.lock().unwrap().denial_fails_stream = true;
    }

    /// Retire le périphérique sans faire échouer le flux, comme le fait un serveur de son
    /// quand il déplace le flux vers une autre source.
    pub fn remove_device(&self) {
        self.shared.state.lock().unwrap().removed = true;
    }

    /// Fait paniquer `check_device`.
    pub fn panic_in_check_device(&self) {
        self.shared.state.lock().unwrap().check_panics = true;
    }

    pub fn is_streaming(&self) -> bool {
        self.shared.state.lock().unwrap().stream.is_some()
    }

    pub fn streams_started(&self) -> usize {
        self.shared.state.lock().unwrap().streams_started
    }
}

impl Backend for FakeBackend {
    fn permission_status(&self) -> Permission {
        self.shared
            .state
            .lock()
            .unwrap()
            .permission
            .unwrap_or(Permission::Granted)
    }

    fn denial_is_silent(&self) -> bool {
        !self.shared.state.lock().unwrap().denial_fails_stream
    }

    fn list_input_devices(&self) -> Result<Vec<InputDevice>, BackendError> {
        Ok(vec![self.shared.device.clone()])
    }

    fn open_device(&self, id: Option<&str>) -> Result<Box<dyn OpenDevice>, BackendError> {
        if let Some(error) = self.shared.state.lock().unwrap().next_open_error.take() {
            return Err(error);
        }
        if id.is_some_and(|id| id != self.shared.device.id) {
            return Err(BackendError::new(
                BackendErrorKind::DeviceNotAvailable,
                format!("No input device with ID {id:?}"),
            ));
        }
        Ok(Box::new(FakeOpenDevice(self.clone())))
    }
}

struct FakeOpenDevice(FakeBackend);

impl OpenDevice for FakeOpenDevice {
    fn info(&self) -> &InputDevice {
        &self.0.shared.device
    }

    fn format(&self) -> DeviceFormat {
        self.0.shared.format
    }

    fn start(
        self: Box<Self>,
        data: DataCallback,
        error: ErrorCallback,
    ) -> Result<Box<dyn InputStream>, BackendError> {
        let gate = self.0.shared.state.lock().unwrap().start_gate.take();
        if let Some(gate) = gate {
            gate.wait();
        }
        let mut state = self.0.shared.state.lock().unwrap();
        if state.stream.is_some() {
            return Err(BackendError::new(
                BackendErrorKind::DeviceBusy,
                "the fake runs one stream at a time",
            ));
        }
        state.stream = Some((data, error));
        state.streams_started += 1;
        drop(state);
        Ok(Box::new(FakeStream(self.0)))
    }
}

struct FakeStream(FakeBackend);

impl InputStream for FakeStream {
    fn check_device(&mut self) -> Result<(), BackendError> {
        // Lire, puis paniquer, pour que la panique n'empoisonne pas l'état du faux backend.
        let (removed, panics) = {
            let state = self.0.shared.state.lock().unwrap();
            (state.removed, state.check_panics)
        };
        if panics {
            panic!("fake backend bug");
        }
        if removed {
            return Err(BackendError::new(
                BackendErrorKind::DeviceNotAvailable,
                "the fake device was removed",
            ));
        }
        Ok(())
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        let gate = self.0.shared.state.lock().unwrap().teardown_gate.take();
        if let Some(gate) = gate {
            gate.wait();
        }
        self.0.shared.state.lock().unwrap().stream = None;
    }
}
