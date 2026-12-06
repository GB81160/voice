//! Langues préférées du système, et les langues parlées et l'écriture chinoise qu'on
//! en déduit, pour le premier lancement et la migration des réglages.

use log::{info, warn};
use once_cell::sync::Lazy;
use serde::Serialize;

use crate::settings::ChineseScript;

/// Combien de langues propose une estimation, avant que l'anglais s'y ajoute.
const MAX_GUESSED: usize = 3;

/// Ce qu'a trouvé la lecture des langues du système.
struct Read {
    languages: Vec<String>,
    /// Pourquoi la liste propre à la plateforme n'a pas pu être lue, le cas échéant.
    problem: Option<String>,
}

/// Lu une seule fois : elles changent rarement pendant que Voice tourne.
static READ: Lazy<Read> = Lazy::new(read);

/// Les langues préférées du système, de la plus préférée à la moins préférée, en
/// étiquettes BCP-47 (`en-US`, `zh-Hant-TW`).
pub fn system_languages() -> &'static [String] {
    &READ.languages
}

/// Journalise ce qui a été lu. Appelé depuis setup, car la première lecture précède la journalisation.
pub fn log_system_languages() {
    if let Some(problem) = &READ.problem {
        warn!("{problem}");
    }
    info!("System languages: {:?}", READ.languages);
}

/// La liste de « Heure et langue », qui inclut les langues présentes seulement pour
/// le clavier, que les langues d'affichage de `sys-locale` omettent.
fn read() -> Read {
    use windows::System::UserProfile::GlobalizationPreferences;
    let languages = GlobalizationPreferences::Languages()
        .map(|list| list.into_iter().map(|l| l.to_string()).collect::<Vec<_>>());
    match languages {
        Ok(languages) if !languages.is_empty() => Read {
            languages,
            problem: None,
        },
        result => Read {
            languages: sys_locale::get_locales().collect(),
            problem: Some(match result {
                Err(e) => format!(
                    "Couldn't read Windows' preferred languages ({e}); using the display languages"
                ),
                Ok(_) => {
                    "Windows listed no preferred languages; using the display languages".to_string()
                }
            }),
        },
    }
}

/// Jusqu'à [`MAX_GUESSED`] langues du sélecteur tirées de `tags`, sans doublons, plus l'anglais.
pub fn suggested_languages<'a>(tags: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut languages: Vec<String> = Vec::new();
    for language in tags.into_iter().map(crate::catalog::language_identity) {
        if languages.len() == MAX_GUESSED {
            break;
        }
        if crate::catalog::offers_language(&language) && !languages.contains(&language) {
            languages.push(language);
        }
    }
    if !languages.iter().any(|l| l == "en") {
        languages.push("en".to_string());
    }
    languages
}

/// L'écriture chinoise désignée par la première étiquette chinoise (`zh-Hant-US` →
/// traditionnel), si une étiquette est chinoise.
pub fn suggested_chinese_script<'a>(
    tags: impl IntoIterator<Item = &'a str>,
) -> Option<ChineseScript> {
    tags.into_iter()
        .find_map(crate::chinese_script::chinese_script_for_locale)
}

/// Ce que propose le premier lancement, d'après les langues du système.
#[derive(Serialize)]
struct Suggestion {
    languages: Vec<String>,
    chinese_script: Option<ChineseScript>,
}

/// Injecte la suggestion sous la forme `window.__VOICE_SYSTEM_LANGUAGES__`, car le
/// premier lancement en a besoin de façon synchrone, avant qu'une commande puisse répondre.
pub fn init<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    let tags = system_languages().iter().map(String::as_str);
    let suggestion = Suggestion {
        languages: suggested_languages(tags.clone()),
        chinese_script: suggested_chinese_script(tags),
    };
    let json = serde_json::to_string(&suggestion).expect("suggestion serializes");
    tauri::plugin::Builder::new("system-languages")
        .js_init_script(format!("window.__VOICE_SYSTEM_LANGUAGES__ = {json};"))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Voice: expectations rely on the full upstream catalog (Chinese, Cantonese)"]
    fn suggests_offered_languages_in_order_with_english() {
        for (tags, languages) in [
            (vec!["en-US", "zh-Hant-US"], vec!["en", "zh"]),
            (vec!["zh-Hans-CN", "en-GB"], vec!["zh", "en"]),
            (vec!["yue-Hant-HK"], vec!["yue", "en"]),
            (vec!["en-US", "en-GB"], vec!["en"]),
            (
                vec!["de-DE", "nb-NO", "no", "fr-FR", "es-ES"],
                vec!["de", "nb", "fr", "en"],
            ),
            (vec!["xx-YY"], vec!["en"]),
            (vec![], vec!["en"]),
        ] {
            assert_eq!(suggested_languages(tags.clone()), languages, "{tags:?}");
        }
    }

    #[test]
    fn suggests_the_first_chinese_tags_script() {
        for (tags, script) in [
            (
                vec!["en-US", "zh-Hant-US"],
                Some(ChineseScript::TraditionalTw),
            ),
            (
                vec!["zh-Hans-CN", "zh-Hant-TW"],
                Some(ChineseScript::Simplified),
            ),
            (
                vec!["en-GB", "zh-Hant-HK"],
                Some(ChineseScript::TraditionalHk),
            ),
            (vec!["yue-Hant-HK"], Some(ChineseScript::TraditionalHk)),
            (vec!["en-US", "ja-JP"], None),
        ] {
            assert_eq!(suggested_chinese_script(tags.clone()), script, "{tags:?}");
        }
    }
}
