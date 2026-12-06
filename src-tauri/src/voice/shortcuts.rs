//! Les raccourcis par défaut de Voice.
//!
//! Les chaînes suivent la syntaxe de voice-keys (l'implémentation par défaut sous Windows) :
//! `super` est la touche Windows. Un raccourci fait seulement de modificateurs comme Ctrl+Win est
//! enregistré en mode bloquant : voice-keys 0.3.5 avale l'appui du modificateur
//! qui complète la combinaison et injecte une touche inerte « menu mask » (VK 0xE8) tant que Win
//! est tenue, si bien que relâcher Win n'ouvre pas le menu Démarrer (voir son
//! `platform/windows/listener.rs`). Le repli global-shortcut de Tauri ne peut pas
//! enregistrer un raccourci fait seulement de modificateurs.

/// Démarre et arrête une dictée : un appui court verrouille l'enregistrement, un
/// appui long enregistre jusqu'au relâchement (activation maintien ou bascule).
pub const TRANSCRIBE: &str = "ctrl+super";

/// Le mode commande : le raccourci de dictée plus Shift (`voice::hotkey`).
pub const COMMAND_MODE: &str = "ctrl+super+shift";

/// Annule l'enregistrement en cours.
pub const CANCEL: &str = "escape";

/// Nom et description en français de chaque raccourci (tutoiement).
pub const TRANSCRIBE_NAME: &str = "Dicter";
pub const TRANSCRIBE_DESCRIPTION: &str =
    "Démarre ou arrête la dictée : ta voix devient du texte dans l'app active.";
pub const COMMAND_MODE_NAME: &str = "Mode commande";
pub const COMMAND_MODE_DESCRIPTION: &str =
    "Réécrit la sélection ou rédige au curseur selon ta consigne.";
pub const CANCEL_NAME: &str = "Annuler";
pub const CANCEL_DESCRIPTION: &str = "Annule la dictée en cours, sans rien coller.";

/// Raccourcis hérités de l'amont que le PRD ne prévoit pas.
pub const RETIRED_BINDINGS: [&str; 1] = ["transcribe_with_post_process"];

/// Le nom et la description en français d'un id de liaison, si Voice le connaît.
#[must_use]
pub fn french_texts(id: &str) -> Option<(&'static str, &'static str)> {
    match id {
        "transcribe" => Some((TRANSCRIBE_NAME, TRANSCRIBE_DESCRIPTION)),
        crate::voice::hotkey::COMMAND_BINDING => {
            Some((COMMAND_MODE_NAME, COMMAND_MODE_DESCRIPTION))
        }
        "cancel" => Some((CANCEL_NAME, CANCEL_DESCRIPTION)),
        _ => None,
    }
}

/// Pourquoi un raccourci ne peut pas être réglé ou capturé, en français pour la personne.
/// L'interface les affiche après « Impossible d'enregistrer ce raccourci : ».
pub mod messages {
    /// Le raccourci n'a aucune touche.
    pub const EMPTY: &str = "Le raccourci ne peut pas être vide.";
    /// Un autre raccourci de Voice utilise déjà ces touches.
    pub const ALREADY_IN_USE: &str = "Ce raccourci est déjà pris par une autre fonction de Voice.";
    /// Windows a refusé d'enregistrer le raccourci.
    pub const REFUSED_BY_WINDOWS: &str =
        "Windows refuse ce raccourci : une autre application l'utilise peut-être déjà.";
    /// La capture de repli ne peut pas utiliser la touche Fn.
    pub const FN_KEY: &str = "La touche Fn ne peut pas servir dans ce raccourci.";
    /// La capture de repli a besoin d'une touche en plus des modificateurs.
    pub const NEEDS_MAIN_KEY: &str =
        "Ajoute une touche principale (lettre, chiffre, F1…) en plus de Ctrl, Alt, Maj ou Win.";
    /// Plus d'une touche qui n'est pas un modificateur.
    pub const SEVERAL_MAIN_KEYS: &str =
        "Ce raccourci contient plusieurs touches principales : garde-en une seule.";
    /// Une capture des touches est déjà en cours.
    pub const ALREADY_CAPTURING: &str = "Un raccourci est déjà en cours de saisie.";
    /// L'écouteur clavier de la capture n'a pas pu démarrer.
    pub const CAPTURE_FAILED: &str =
        "Voice n'a pas pu écouter le clavier pour saisir le raccourci.";
    /// La capture n'est disponible qu'avec le hook clavier propre à Voice.
    pub const CAPTURE_UNAVAILABLE: &str =
        "La saisie des raccourcis n'est pas disponible avec la capture de secours du clavier.";
    /// Le thread qui surveille le clavier ne répond pas.
    pub const NOT_RESPONDING: &str =
        "Les raccourcis clavier ne répondent plus. Redémarre Voice puis réessaie.";
    /// Le hook clavier n'a pas pu démarrer.
    pub const HOOK_FAILED: &str = "Voice n'a pas pu surveiller le clavier.";

    /// Le texte du raccourci n'est pas une combinaison que Voice connaît.
    #[must_use]
    pub fn unrecognized(shortcut: &str) -> String {
        format!("Voice ne reconnaît pas le raccourci « {shortcut} ».")
    }

    /// Le refus d'un raccourci par voice-keys, sans son texte anglais.
    #[must_use]
    pub fn from_hook_error(error: &voice_keys::Error) -> String {
        use voice_keys::Error;
        match error {
            Error::EmptyHotkey => EMPTY.to_owned(),
            Error::HotkeyAlreadyRegistered(_) => ALREADY_IN_USE.to_owned(),
            Error::InvalidHotkeyFormat(_) => SEVERAL_MAIN_KEYS.to_owned(),
            Error::UnknownKey(key) | Error::UnknownModifier(key) => {
                format!("Voice ne reconnaît pas la touche « {key} ».")
            }
            _ => NOT_RESPONDING.to_owned(),
        }
    }
}

/// Retire les raccourcis abandonnés et donne aux autres leurs textes français,
/// en gardant les touches choisies par l'utilisateur. Renvoie si quelque chose a changé.
pub fn migrate_bindings<S: std::hash::BuildHasher>(
    bindings: &mut std::collections::HashMap<String, crate::settings::ShortcutBinding, S>,
) -> bool {
    let before = bindings.len();
    bindings.retain(|id, _| !RETIRED_BINDINGS.contains(&id.as_str()));
    let mut changed = bindings.len() != before;
    for (id, binding) in bindings.iter_mut() {
        if let Some((name, description)) = french_texts(id) {
            if binding.name != name || binding.description != description {
                name.clone_into(&mut binding.name);
                description.clone_into(&mut binding.description);
                changed = true;
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{get_default_settings, ShortcutActivation};

    /// Indique si deux chaînes de raccourci voice-keys désignent la même combinaison,
    /// quels que soient l'ordre ou la casse de leurs parties.
    fn same_combination(a: &str, b: &str) -> bool {
        let parts = |s: &str| {
            let mut parts: Vec<String> = s
                .split('+')
                .map(|p| p.trim().to_ascii_lowercase())
                .filter(|p| !p.is_empty())
                .collect();
            parts.sort_unstable();
            parts
        };
        parts(a) == parts(b)
    }

    #[test]
    fn combinations_compare_without_order_or_case() {
        assert!(same_combination("ctrl+super+shift", "Shift+Ctrl+Super"));
        assert!(!same_combination("ctrl+super", "ctrl+super+shift"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_defaults_are_ctrl_win_hold_or_toggle_and_escape() {
        let settings = get_default_settings();
        assert_eq!(
            settings.shortcut_activation,
            ShortcutActivation::HoldOrToggle
        );
        let binding = |id: &str| settings.bindings[id].default_binding.clone();
        assert_eq!(binding("transcribe"), TRANSCRIBE);
        assert_eq!(binding("command_mode"), COMMAND_MODE);
        assert_eq!(binding("cancel"), CANCEL);
    }

    #[test]
    fn defaults_are_hold_or_toggle_on_every_platform() {
        assert_eq!(
            get_default_settings().shortcut_activation,
            ShortcutActivation::HoldOrToggle
        );
    }

    #[test]
    fn no_default_binding_takes_the_command_mode_or_collides() {
        let settings = get_default_settings();
        let defaults: Vec<&str> = settings
            .bindings
            .values()
            .filter(|b| b.id != crate::voice::hotkey::COMMAND_BINDING)
            .map(|b| b.default_binding.as_str())
            .collect();
        for (i, binding) in defaults.iter().enumerate() {
            assert!(
                !same_combination(binding, COMMAND_MODE),
                "{binding} takes the Command Mode shortcut"
            );
            for other in &defaults[i + 1..] {
                assert!(!same_combination(binding, other), "{binding} twice");
            }
        }
    }

    fn binding(id: &str, name: &str, key: &str) -> crate::settings::ShortcutBinding {
        crate::settings::ShortcutBinding {
            id: id.to_owned(),
            name: name.to_owned(),
            description: "Converts your speech into text.".to_owned(),
            default_binding: key.to_owned(),
            current_binding: key.to_owned(),
        }
    }

    #[test]
    fn migration_removes_the_retired_shortcut_and_frenchifies_the_rest() {
        let mut bindings = std::collections::HashMap::new();
        for (id, name, key) in [
            ("transcribe", "Transcribe", "f13"),
            (
                "transcribe_with_post_process",
                "Transcribe with Post-Processing",
                "ctrl+shift+space",
            ),
            ("cancel", "Cancel", "escape"),
            ("other", "Other", "f14"),
        ] {
            bindings.insert(id.to_owned(), binding(id, name, key));
        }
        assert!(migrate_bindings(&mut bindings));
        assert!(!bindings.contains_key("transcribe_with_post_process"));
        assert_eq!(bindings["transcribe"].name, "Dicter");
        assert_eq!(bindings["transcribe"].current_binding, "f13");
        assert_eq!(bindings["cancel"].name, "Annuler");
        assert_eq!(bindings["cancel"].description, CANCEL_DESCRIPTION);
        // Une liaison inconnue est laissée telle quelle.
        assert_eq!(bindings["other"].name, "Other");
        // Idempotent.
        assert!(!migrate_bindings(&mut bindings));
    }

    #[test]
    fn default_shortcuts_are_named_in_french() {
        for binding in get_default_settings().bindings.values() {
            let (name, description) = french_texts(&binding.id).unwrap();
            assert_eq!(binding.name, name);
            assert_eq!(binding.description, description);
        }
        assert!(!get_default_settings()
            .bindings
            .contains_key(RETIRED_BINDINGS[0]));
    }

    #[test]
    fn shortcut_errors_are_in_french() {
        // Les deux cas qu'une personne rencontre le plus : une capture vide, une combinaison déjà prise.
        assert_eq!(
            crate::shortcut::keyboard_hook::validate_shortcut("  "),
            Err(messages::EMPTY.to_owned())
        );
        assert_eq!(
            crate::shortcut::tauri_impl::validate_shortcut(""),
            Err(messages::EMPTY.to_owned())
        );
        let taken = voice_keys::Error::HotkeyAlreadyRegistered("ctrl+super (id: 1)".to_owned());
        assert_eq!(messages::from_hook_error(&taken), messages::ALREADY_IN_USE);
        assert!(messages::ALREADY_IN_USE.contains("déjà pris"));

        let unknown = "ctrl+pomme"
            .parse::<voice_keys::Hotkey>()
            .expect_err("pomme is no key");
        assert_eq!(
            messages::from_hook_error(&unknown),
            "Voice ne reconnaît pas la touche « pomme »."
        );
        assert_eq!(
            crate::shortcut::keyboard_hook::validate_shortcut("ctrl+pomme"),
            Err("Voice ne reconnaît pas la touche « pomme ».".to_owned())
        );
        assert_eq!(
            crate::shortcut::tauri_impl::validate_shortcut("ctrl+alt"),
            Err(messages::NEEDS_MAIN_KEY.to_owned())
        );
        assert_eq!(
            crate::shortcut::tauri_impl::validate_shortcut("fn+a"),
            Err(messages::FN_KEY.to_owned())
        );
        assert_eq!(
            crate::shortcut::tauri_impl::validate_shortcut("option_left+space"),
            Err(messages::unrecognized("option_left+space"))
        );
    }

    #[test]
    fn the_hook_parses_the_defaults() {
        for shortcut in [TRANSCRIBE, COMMAND_MODE, CANCEL] {
            assert!(
                shortcut.parse::<voice_keys::Hotkey>().is_ok(),
                "{shortcut} must parse"
            );
        }
    }
}
