//! Noms anglais d'affichage des codes de langue de transcription, pour le menu de
//! la zone de notification.
//!
//! La fenêtre des réglages nomme les langues avec `Intl.DisplayNames` dans la langue
//! de l'interface ; la zone de notification n'a pas `Intl`, elle utilise donc les
//! noms anglais de l'ISO 639.

use isolang::Language;

/// Noms usuels qui diffèrent de ceux de l'ISO 639 ("Modern Greek", "Pushto").
const OVERRIDES: &[(&str, &str)] = &[
    ("el", "Greek"),
    ("ht", "Haitian Creole"),
    ("nb", "Norwegian"),
    ("pa", "Punjabi"),
    ("ps", "Pashto"),
    ("yue", "Cantonese"),
];

/// Le nom anglais d'une langue, à partir de n'importe quel code utilisé par un modèle
/// ou un réglage (`en-US`, `jw`). Se rabat sur le code lui-même.
pub fn language_name(code: &str) -> String {
    let identity = crate::catalog::language_identity(code);
    if let Some((_, name)) = OVERRIDES.iter().find(|(c, _)| *c == identity) {
        return (*name).to_string();
    }
    let language = match identity.len() {
        2 => Language::from_639_1(&identity),
        3 => Language::from_639_3(&identity),
        _ => None,
    };
    language
        .map(|l| l.to_name().to_string())
        .unwrap_or(identity)
}

#[cfg(test)]
mod tests {
    use super::language_name;

    #[test]
    fn names_codes_however_spelled() {
        assert_eq!(language_name("en-US"), "English");
        assert_eq!(language_name("zh"), "Chinese");
        assert_eq!(language_name("no"), "Norwegian");
        assert_eq!(language_name("yue"), "Cantonese");
        assert_eq!(language_name("jw"), "Javanese");
        assert_eq!(language_name("xx"), "xx");
    }
}
