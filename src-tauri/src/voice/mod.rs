//! Ajouts propres à Voice au code hérité de l'amont.
//!
//! Tout ce que Voice ajoute vit ici, pour que les modules hérités s'écartent
//! le moins possible de l'amont : ils n'appellent ce module qu'en quelques
//! points d'accroche documentés. Contrairement aux modules hérités, ce module est
//! soumis à `clippy::pedantic`, aux erreurs typées `thiserror` et à l'absence
//! de `unwrap()`/`expect()` hors des tests.

pub mod bar;
pub mod bar_input;
pub mod catalog;
pub mod clipboard_retry;
pub mod context;
pub mod error_text;
pub mod focus;
pub mod hotkey;
pub mod learning;
pub mod llm;
pub mod meeting;
pub mod mic_test;
pub mod pipeline;
pub mod policy;
pub mod privacy;
#[cfg(feature = "recette")]
pub mod recette;
pub mod selection;
pub mod shortcuts;
pub mod spacing;
pub mod store;
pub mod tray_menu;
pub mod warmup;
