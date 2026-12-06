use crate::Error;
use crate::backend::{Backend, cpal::CpalBackend};
use crate::capture::engine::open_error;

/// Liste les périphériques d'entrée. Appelable à tout moment, depuis n'importe quel fil.
pub fn list_input_devices() -> Result<Vec<InputDevice>, Error> {
    CpalBackend::shared()
        .list_input_devices()
        .map_err(|e| open_error(e, None))
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputDevice {
    /// À passer en `RecorderConfig::device` pour ouvrir ce périphérique.
    pub id: String,
    pub name: String,
    /// Distingue les périphériques de même nom : 0 pour le premier, 1 pour le
    /// deuxième, et ainsi de suite.
    pub occurrence: u32,
    pub backend: String,
    pub is_default: bool,
    /// Indique si `id` survit à un redémarrage ou à un rebranchement. False signifie : au mieux.
    pub id_is_stable: bool,
    /// Canaux au format système du périphérique, pour `Channels::Only`. `None` si
    /// le périphérique ne l'a pas indiqué.
    pub channels: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Permission {
    Granted,
    Denied,
    NotDetermined,
    /// Pas de réponse à l'avance (réglages Windows illisibles) ;
    /// le refus apparaît à `open`.
    Unknown,
}

/// État de l'autorisation du micro. Lecture synchrone ; ne demande jamais rien.
pub fn permission_status() -> Permission {
    crate::backend::permission::permission_status()
}
