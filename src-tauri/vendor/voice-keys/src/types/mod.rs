//! Types de base des raccourcis clavier

mod hotkey;
mod key;
mod modifiers;

pub use hotkey::{Hotkey, HotkeyEvent, HotkeyId, HotkeyState, KeyEvent};
pub use key::Key;
pub use modifiers::Modifiers;
