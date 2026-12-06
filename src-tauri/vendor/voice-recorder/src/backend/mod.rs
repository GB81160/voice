//! Le trait `Backend` entre le moteur et la plateforme : `cpal/` en
//! production, `fake.rs` dans les tests. Tout ce qui dépend de la plateforme vit ici.

pub(crate) mod cpal;
#[cfg(any(test, feature = "test-backend"))]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod fake;
pub(crate) mod permission;

use std::{borrow::Cow, fmt};

use dasp_sample::{I24, Sample, U24};

use crate::{InputDevice, Permission};

pub(crate) trait Backend: Send + Sync + 'static {
    fn list_input_devices(&self) -> Result<Vec<InputDevice>, BackendError>;

    /// Résout `id`, ou le périphérique par défaut pour `None`, et lit son format système.
    fn open_device(&self, id: Option<&str>) -> Result<Box<dyn OpenDevice>, BackendError>;

    fn permission_status(&self) -> Permission;

    /// Indique si un micro refusé livre du silence au lieu de faire échouer le
    /// flux, auquel cas le moteur doit vérifier l'autorisation. Toujours faux avec WASAPI,
    /// qui fait échouer le flux ; le faux backend des tests couvre l'autre cas.
    fn denial_is_silent(&self) -> bool;
}

/// Un périphérique résolu dont le flux d'entrée n'est pas encore construit.
pub(crate) trait OpenDevice {
    fn info(&self) -> &InputDevice;

    /// Le format système du périphérique ; la bibliothèque n'en demande jamais d'autre.
    fn format(&self) -> DeviceFormat;

    /// Construit et démarre le flux. `data` tourne sur le fil temps réel ;
    /// `error` aussi, parfois.
    fn start(
        self: Box<Self>,
        data: DataCallback,
        error: ErrorCallback,
    ) -> Result<Box<dyn InputStream>, BackendError>;
}

/// Un flux d'entrée en cours. Le libérer arrête le flux et libère le
/// périphérique. Pas `Send` : il est créé, possédé et libéré sur un seul fil.
pub(crate) trait InputStream {
    /// `Err` si le périphérique a disparu sans que le flux ait échoué. Appelé à chaque
    /// tic du chien de garde ; ne doit pas bloquer. Le backend cpal (WASAPI) garde
    /// l'implémentation par défaut ; seul le faux backend des tests s'en sert.
    fn check_device(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
}

/// Reçoit chaque bloc d'échantillons entrelacés du périphérique. Appelé sur le
/// fil temps réel : ne doit ni allouer, ni verrouiller, ni journaliser, ni bloquer.
pub(crate) type DataCallback = Box<dyn FnMut(InputData<'_>) + Send + 'static>;

/// Reçoit les erreurs du flux. Peut être appelé sur le fil temps réel.
pub(crate) type ErrorCallback = Box<dyn FnMut(BackendError) + Send + 'static>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeviceFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
}

/// Formats d'échantillon de périphérique acceptés par le moteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleFormat {
    U8,
    I8,
    U16,
    I16,
    U24,
    I24,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
}

/// Les échantillons d'un rappel, au format du périphérique.
#[derive(Debug, Clone, Copy)]
pub(crate) enum InputData<'a> {
    U8(&'a [u8]),
    I8(&'a [i8]),
    U16(&'a [u16]),
    I16(&'a [i16]),
    U24(&'a [U24]),
    I24(&'a [I24]),
    U32(&'a [u32]),
    I32(&'a [i32]),
    U64(&'a [u64]),
    I64(&'a [i64]),
    F32(&'a [f32]),
    F64(&'a [f64]),
}

/// Un type d'échantillon de périphérique, converti en `f32` comme le fait `cpal::Sample`.
pub(crate) trait InputSample: Copy + Send + 'static {
    fn to_f32(self) -> f32;
    fn wrap(data: &[Self]) -> InputData<'_>;
}

macro_rules! input_sample {
    ($($t:ty => $variant:ident),*) => {$(
        impl InputSample for $t {
            #[inline]
            fn to_f32(self) -> f32 {
                self.to_sample::<f32>()
            }
            fn wrap(data: &[Self]) -> InputData<'_> {
                InputData::$variant(data)
            }
        }
    )*};
}

input_sample!(
    u8 => U8, i8 => I8, u16 => U16, i16 => I16, U24 => U24, I24 => I24, u32 => U32,
    i32 => I32, u64 => U64, i64 => I64,
    f32 => F32, f64 => F64
);

/// Une erreur de plateforme classée. Le message est repris tel quel, sauf pour les erreurs
/// dont le flux se remet, qui prennent un texte fixe pour ne pas allouer sur le fil audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackendError {
    pub kind: BackendErrorKind,
    pub message: Cow<'static, str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackendErrorKind {
    /// Pas de tel périphérique, pas de périphérique par défaut, ou le périphérique a disparu.
    DeviceNotAvailable,
    DeviceBusy,
    PermissionDenied,
    /// Le format du périphérique ne peut pas être capturé.
    UnsupportedConfig,
    /// Le flux ne peut plus tourner tel qu'il a été construit.
    StreamInvalidated,
    /// Redirigé vers un nouveau périphérique par défaut. Fait échouer l'enregistreur : ce n'est plus le
    /// périphérique qui a été ouvert.
    DeviceChanged,
    /// Un débordement ou une pénurie de tampon ; le flux continue de tourner.
    Xrun,
    /// L'ordonnancement temps réel a été refusé ; le flux continue de tourner.
    RealtimeDenied,
    Other,
}

impl BackendErrorKind {
    /// Indique si le flux continue de tourner sans changement après cette erreur.
    pub fn stream_survives(self) -> bool {
        matches!(self, Self::Xrun | Self::RealtimeDenied)
    }
}

impl BackendError {
    pub fn new(kind: BackendErrorKind, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BackendError {}
