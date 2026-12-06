//! Internationalisation du menu de la zone de notification
//!
//! Tout est généré automatiquement à la compilation par build.rs à partir des
//! fichiers de langue du front (src/i18n/locales/*/translation.json).
//!
//! Le translation.json anglais est l'unique source de vérité :
//! - les champs de la structure TrayStrings dérivent des clés anglaises "tray",
//!   plus les titres des notifications (voir `build.rs`)
//! - toutes les langues sont découvertes automatiquement dans le dossier des locales
//!
//! Pour ajouter une entrée au menu de la zone de notification :
//! 1. Ajoute la clé dans en/translation.json sous "tray"
//! 2. Ajoute les traductions dans les autres fichiers de langue
//! 3. Mets à jour tray.rs pour utiliser le nouveau champ (par exemple strings.new_field)

// Voice : le `TrayStrings` généré garde les libellés hérités (annuler, vérification
// de mise à jour, copier, décharger) que le menu de la zone de notification de Voice
// (`voice::tray_menu`) n'affiche plus.
#![allow(dead_code)]

use once_cell::sync::Lazy;
use std::collections::HashMap;

// Inclut la structure TrayStrings et la table statique TRANSLATIONS générées automatiquement
include!(concat!(env!("OUT_DIR"), "/tray_translations.rs"));

/// La seule langue de la zone de notification compilée dans Voice (voir `build.rs`).
const VOICE_LOCALE: &str = "fr";

/// Renvoie les textes du menu de la zone de notification.
///
/// Voice : la zone de notification est en français, quoi que dise `_locale`.
pub fn get_tray_translations(_locale: Option<String>) -> TrayStrings {
    TRANSLATIONS.get(VOICE_LOCALE).cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{get_tray_translations, TRANSLATIONS, VOICE_LOCALE};

    #[test]
    fn only_french_is_compiled_in() {
        assert_eq!(
            TRANSLATIONS.keys().copied().collect::<Vec<_>>(),
            [VOICE_LOCALE]
        );
    }

    #[test]
    fn every_locale_gets_the_french_tray() {
        let french = format!("{:?}", TRANSLATIONS[VOICE_LOCALE]);
        for locale in [
            None,
            Some("en-US"),
            Some("de"),
            Some("fr-FR"),
            Some("xx-YY"),
        ] {
            assert_eq!(
                format!("{:?}", get_tray_translations(locale.map(str::to_owned))),
                french,
                "{locale:?}"
            );
        }
    }

    #[test]
    fn french_labels_are_filled() {
        let strings = get_tray_translations(None);
        for label in [
            &strings.settings,
            &strings.quit,
            &strings.cancel,
            &strings.model,
        ] {
            assert!(!label.is_empty());
        }
    }
}
