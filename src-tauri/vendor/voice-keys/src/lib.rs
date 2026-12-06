//! Raccourcis clavier globaux de Voice, par un hook clavier bas niveau de
//! Windows (aucune permission particulière requise).
//!
//! # Fonctionnalités
//!
//! - **Raccourcis globaux** : enregistre des raccourcis clavier valables dans tout le système, même
//!   quand l'application n'a pas le focus
//! - **Blocage des raccourcis** : les raccourcis enregistrés n'atteignent pas les autres applications
//! - **Raccourcis de modificateurs seuls** : prise en charge de raccourcis comme `Cmd+Shift` sans touche
//! - **Lecture de chaînes** : lit un raccourci depuis une chaîne comme `"Ctrl+Alt+Space"`
//! - **Enregistrement de raccourcis** : [`KeyboardListener`] bas niveau pour construire
//!   les écrans « enregistre un raccourci »
//! - **Prise en charge de Serde** : tous les types implémentent `Serialize`/`Deserialize`
//!
//! # Démarrage rapide
//!
//! ```no_run
//! use voice_keys::{HotkeyManager, Hotkey, Modifiers, Key};
//!
//! fn main() -> voice_keys::Result<()> {
//!     let manager = HotkeyManager::new()?;
//!
//!     // Enregistre Cmd+Shift+K avec le constructeur typé
//!     let hotkey = Hotkey::new(Modifiers::CMD | Modifiers::SHIFT, Key::K)?;
//!     let id = manager.register(hotkey)?;
//!
//!     // Ou lit le raccourci depuis une chaîne (pratique pour une saisie d'interface ou de configuration)
//!     let hotkey2: Hotkey = "Ctrl+Alt+Space".parse()?;
//!     let id2 = manager.register(hotkey2)?;
//!
//!     println!("Registered hotkeys: {:?}, {:?}", id, id2);
//!
//!     // Attend les événements de raccourci
//!     while let Ok(event) = manager.recv() {
//!         println!("Hotkey triggered: {:?}", event.id);
//!     }
//!
//!     Ok(())
//! }
//! ```
//!
//! # Enregistrer un raccourci
//!
//! Pour construire un écran « appuie sur une touche pour définir le raccourci », utiliser [`KeyboardListener`] :
//!
//! ```no_run
//! use voice_keys::KeyboardListener;
//!
//! let listener = KeyboardListener::new()?;
//!
//! // Écoute les événements clavier
//! while let Ok(event) = listener.recv() {
//!     if event.is_key_down {
//!         if let Ok(hotkey) = event.as_hotkey() {
//!             println!("User pressed: {}", hotkey);
//!             break;
//!         }
//!     }
//! }
//! # Ok::<(), voice_keys::Error>(())
//! ```
//!

mod error;
mod listener;
mod manager;
mod platform;
mod typed;
mod types;

pub use error::{Error, Result};
pub use listener::{BlockingHotkeys, KeyboardListener};
pub use manager::HotkeyManager;
pub use typed::{before_cursor, forget_cursor, seed_cursor};
pub use types::{Hotkey, HotkeyEvent, HotkeyId, HotkeyState, Key, KeyEvent, Modifiers};
