//! Réglages que Voice impose quoi qu'il soit enregistré.
//!
//! Voice ne transcrit que le français, affiche une interface en français (frontend et
//! zone de notification) et n'appelle jamais le réseau de lui-même.
//! [`enforce`] s'exécute à chaque lecture des réglages (`settings::get_settings`) : une
//! valeur écrite par un build plus ancien, la zone de notification ou le frontend ne peut donc jamais atteindre
//! le moteur : chaque chemin de transcription lit sa langue dans ces
//! réglages via `language_detection::plan_for`.

use crate::settings::AppSettings;

/// La seule langue de transcription (ISO 639-1), passée à transcribe.cpp comme
/// `RunOptions::language`.
pub const FORCED_LANGUAGE: &str = "fr";

/// La seule langue de l'interface : la locale i18n du frontend (`app_language`)
/// et les libellés de la zone de notification.
pub const INTERFACE_LANGUAGE: &str = "fr";

/// Aligne `settings` sur les choix fixes de Voice. Renvoie si
/// quelque chose a changé, pour que l'appelant enregistre une fois les valeurs corrigées.
pub fn enforce(settings: &mut AppSettings) -> bool {
    let mut changed = false;

    if settings.selected_language != FORCED_LANGUAGE {
        FORCED_LANGUAGE.clone_into(&mut settings.selected_language);
        changed = true;
    }
    if settings.spoken_languages != [FORCED_LANGUAGE] {
        settings.spoken_languages = vec![FORCED_LANGUAGE.to_owned()];
        changed = true;
    }
    if settings.app_language != INTERFACE_LANGUAGE {
        INTERFACE_LANGUAGE.clone_into(&mut settings.app_language);
        changed = true;
    }
    // Traduire vers l'anglais remplacerait le texte français.
    if settings.translate_to_english {
        settings.translate_to_english = false;
        changed = true;
    }
    // Le module de mise à jour est retiré ; un `true` enregistré ne doit pas réapparaître dans l'interface.
    if settings.update_checks_enabled {
        settings.update_checks_enabled = false;
        changed = true;
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::get_default_settings;

    #[test]
    fn defaults_already_comply() {
        let mut settings = get_default_settings();
        assert!(!enforce(&mut settings));
        assert_eq!(settings.selected_language, FORCED_LANGUAGE);
        assert_eq!(settings.app_language, INTERFACE_LANGUAGE);
        assert!(!settings.update_checks_enabled);
    }

    #[test]
    fn a_stored_language_is_forced_to_french() {
        for stored in ["auto", "en", "zh-Hans", ""] {
            let mut settings = get_default_settings();
            settings.selected_language = stored.to_owned();
            assert!(enforce(&mut settings), "{stored} must be corrected");
            assert_eq!(settings.selected_language, "fr");
        }
    }

    #[test]
    fn the_interface_language_is_forced_to_french() {
        for stored in ["en", "fr-FR", "de", ""] {
            let mut settings = get_default_settings();
            settings.app_language = stored.to_owned();
            assert!(enforce(&mut settings), "{stored} must be corrected");
            assert_eq!(settings.app_language, INTERFACE_LANGUAGE);
        }
    }

    #[test]
    fn spoken_languages_become_french_only() {
        let mut settings = get_default_settings();
        settings.spoken_languages = vec!["en".to_owned(), "fr".to_owned()];
        assert!(enforce(&mut settings));
        assert_eq!(settings.spoken_languages, vec!["fr".to_owned()]);
    }

    #[test]
    fn translation_and_update_checks_are_turned_off() {
        let mut settings = get_default_settings();
        settings.translate_to_english = true;
        settings.update_checks_enabled = true;
        assert!(enforce(&mut settings));
        assert!(!settings.translate_to_english);
        assert!(!settings.update_checks_enabled);
    }

    #[test]
    fn enforcing_twice_changes_nothing_the_second_time() {
        let mut settings = get_default_settings();
        settings.selected_language = "de".to_owned();
        assert!(enforce(&mut settings));
        assert!(!enforce(&mut settings));
    }

    #[test]
    fn every_offered_model_plans_a_fixed_french_run() {
        use crate::language_detection::policy::{plan, ModelLanguages, Plan};
        use crate::settings::LanguageDetectionMode;

        let mut settings = get_default_settings();
        settings.selected_language = "auto".to_owned();
        enforce(&mut settings);

        // Les langues des trois modèles incluent le français ; qu'ils détectent
        // la langue eux-mêmes ne doit pas compter.
        let languages: Vec<String> = ["en", "fr", "de"].map(str::to_owned).to_vec();
        for detects in [false, true] {
            for mode in [
                LanguageDetectionMode::WhenNeeded,
                LanguageDetectionMode::Always,
            ] {
                let model = ModelLanguages {
                    languages: &languages,
                    detects,
                    streaming: false,
                };
                let planned = plan(
                    &settings.selected_language,
                    &settings.spoken_languages,
                    &model,
                    mode,
                    &[],
                );
                assert!(
                    matches!(&planned, Plan::Fixed { language, .. } if language == "fr"),
                    "detects={detects}, mode={mode:?}: {planned:?}"
                );
            }
        }
    }
}
