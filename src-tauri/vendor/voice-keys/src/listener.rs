//! Écouteur clavier qui diffuse les événements bruts des touches
//!
//! Ce module fournit un `KeyboardListener` qui diffuse tous les événements clavier,
//! utile pour construire les écrans « enregistre un raccourci ».
//!
//! Repose sur un hook clavier bas niveau de Windows, arrêté proprement avec
//! son fil.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::types::KeyEvent;

pub use crate::platform::state::BlockingHotkeys;

/// Écouteur clavier
///
/// Diffuse tous les événements clavier. Peut, en option, bloquer les événements qui
/// correspondent aux raccourcis enregistrés.
pub struct KeyboardListener {
    event_receiver: Receiver<KeyEvent>,
    _thread_handle: Option<JoinHandle<()>>,
    running: Arc<AtomicBool>,
    blocking_hotkeys: Option<BlockingHotkeys>,
}

impl KeyboardListener {
    /// Crée un KeyboardListener (mode sans blocage)
    ///
    /// Les événements sont observés mais pas bloqués. À utiliser pour les écrans « enregistre un raccourci ».
    pub fn new() -> Result<Self> {
        Self::new_internal(None)
    }

    /// Crée un KeyboardListener capable de bloquer
    ///
    /// Les événements qui correspondent aux raccourcis de l'ensemble fourni n'atteignent pas
    /// les autres applications. L'ensemble peut changer après la création, pour ajouter ou retirer
    /// des raccourcis à la volée.
    ///
    /// Les raccourcis sur un bouton de souris sont détectés mais pas bloqués.
    pub fn new_with_blocking(blocking_hotkeys: BlockingHotkeys) -> Result<Self> {
        Self::new_internal(Some(blocking_hotkeys))
    }

    fn new_internal(blocking_hotkeys: Option<BlockingHotkeys>) -> Result<Self> {
        use crate::platform::windows::listener;
        let state = listener::spawn(blocking_hotkeys)?;
        Ok(KeyboardListener {
            event_receiver: state.event_receiver,
            _thread_handle: state.thread_handle,
            running: state.running,
            blocking_hotkeys: state.blocking_hotkeys,
        })
    }

    /// Renvoie une référence à l'ensemble des raccourcis bloqués (si le blocage est actif)
    pub fn blocking_hotkeys(&self) -> Option<&BlockingHotkeys> {
        self.blocking_hotkeys.as_ref()
    }

    /// Réception bloquante des événements clavier
    ///
    /// Bloque jusqu'à recevoir un événement clavier ou jusqu'à l'arrêt de l'écouteur.
    pub fn recv(&self) -> Result<KeyEvent> {
        self.event_receiver
            .recv()
            .map_err(|_| Error::EventLoopNotRunning)
    }

    /// Réception bloquante avec délai maximal
    ///
    /// Bloque jusqu'à recevoir un événement clavier, jusqu'à l'expiration du délai ou jusqu'à l'arrêt de l'écouteur.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<KeyEvent> {
        self.event_receiver
            .recv_timeout(timeout)
            .map_err(|e| match e {
                std::sync::mpsc::RecvTimeoutError::Timeout => Error::Timeout,
                std::sync::mpsc::RecvTimeoutError::Disconnected => Error::EventLoopNotRunning,
            })
    }

    /// Réception non bloquante des événements clavier
    ///
    /// Renvoie `Some(event)` si un événement est disponible, `None` sinon.
    pub fn try_recv(&self) -> Option<KeyEvent> {
        match self.event_receiver.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => None,
        }
    }
}

impl Drop for KeyboardListener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);

        // La boucle du hook revérifie `running` au moins toutes les ~100 ms :
        // l'attente ci-dessous reste courte.
        if let Some(handle) = self._thread_handle.take() {
            let _ = handle.join();
        }
    }
}
