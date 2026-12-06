//! Gestion des écritures simplifiée et traditionnelle pour la transcription en chinois.
//!
//! La langue de reconnaissance (mandarin ou cantonais) et l'écriture de sortie sont
//! deux choix distincts : la langue détermine ce que le modèle écoute, et le réglage
//! [`ChineseScript`] détermine comment le texte obtenu est écrit.
//!
//! La décision de convertir se prend sur le texte lui-même, pas sur la langue
//! détectée pour le passage : les modèles étiquettent tout un passage avec une seule
//! langue, et une parole mêlant mandarin et anglais est souvent étiquetée anglais.
//! OpenCC ne réécrit que les caractères Han, donc l'anglais du même texte n'est pas
//! touché. Le texte japonais et coréen n'est jamais converti : on le reconnaît à ses
//! kana ou à sa langue.

use crate::audio_toolkit::OutputLanguageEvidence;
use crate::settings::ChineseScript;
use ferrous_opencc::{config::BuiltinConfig, OpenCC};
use log::error;
use std::sync::OnceLock;

/// Variété de chinois parlée ; choisit les tables simplifiées, qui diffèrent pour le cantonais.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChineseVariety {
    Mandarin,
    Cantonese,
}

impl ChineseVariety {
    /// Associe un code de langue de sortie (`zh`, `zh-CN`, `yue`, …) à une variété de
    /// chinois. Toute autre langue renvoie `None` et n'est jamais convertie.
    pub fn from_language(language: &str) -> Option<Self> {
        let base = language.split(&['-', '_'][..]).next()?.to_ascii_lowercase();
        match base.as_str() {
            "zh" => Some(Self::Mandarin),
            "yue" => Some(Self::Cantonese),
            _ => None,
        }
    }
}

/// Idéogrammes CJK (caractères Han), les seuls caractères qu'OpenCC réécrit.
fn is_han(c: char) -> bool {
    matches!(c,
        '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{20000}'..='\u{3134F}')
}

/// Hiragana et katakana, que le chinois n'utilise jamais. Exclut le point médian
/// katakana (・), qui peut apparaître comme ponctuation dans un texte chinois.
fn is_kana(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{309F}'
        | '\u{30A0}'..='\u{30FA}'
        | '\u{30FC}'..='\u{30FF}'
        | '\u{31F0}'..='\u{31FF}'
        | '\u{FF66}'..='\u{FF9F}')
}

/// Langues autres que le chinois qui écrivent nativement des caractères Han.
fn writes_han_natively(language: &str) -> bool {
    let base = language.split(&['-', '_'][..]).next().unwrap_or("");
    base.eq_ignore_ascii_case("ja") || base.eq_ignore_ascii_case("ko")
}

/// La variété selon laquelle convertir `text`, ou `None` quand il faut le laisser tel quel.
///
/// Un texte contenant des caractères Han est traité comme du chinois, sauf s'il
/// contient des kana ou si la langue est le japonais ou le coréen. Toute autre langue
/// est ignorée : elle décrit tout le passage, et un mélange mandarin et anglais est
/// souvent détecté comme de l'anglais. Les tables cantonaises servent quand la langue
/// indique `yue`, sinon celles du mandarin.
pub fn chinese_variety_for_text(
    text: &str,
    output_language: &OutputLanguageEvidence,
) -> Option<ChineseVariety> {
    let language = output_language.language();
    if language.is_some_and(writes_han_natively)
        || !text.chars().any(is_han)
        || text.chars().any(is_kana)
    {
        return None;
    }
    Some(
        language
            .and_then(ChineseVariety::from_language)
            .unwrap_or(ChineseVariety::Mandarin),
    )
}

/// L'écriture dans laquelle une locale écrit le chinois, ou `None` pour les locales non chinoises.
///
/// `zh` est en simplifié, sauf étiquette Hant ou région Taïwan, Hong Kong ou Macao ;
/// le cantonais (`yue`) est en traditionnel, sauf étiquette Hans. Le traditionnel
/// prend les formes de Hong Kong pour Hong Kong, Macao et le cantonais, sinon celles de Taïwan.
pub fn chinese_script_for_locale(locale: &str) -> Option<ChineseScript> {
    let normalized = locale.to_lowercase().replace('_', "-");
    let subtags: Vec<_> = normalized.split('-').collect();
    let has = |subtag: &str| subtags.contains(&subtag);
    let hong_kong = has("hk") || has("mo");

    let script = match subtags.first().copied() {
        Some("zh") if has("hans") => ChineseScript::Simplified,
        Some("zh") if hong_kong => ChineseScript::TraditionalHk,
        Some("zh") if has("hant") || has("tw") => ChineseScript::TraditionalTw,
        Some("zh") => ChineseScript::Simplified,
        Some("yue") if has("hans") => ChineseScript::Simplified,
        Some("yue") if has("tw") => ChineseScript::TraditionalTw,
        Some("yue") => ChineseScript::TraditionalHk,
        _ => return None,
    };
    Some(script)
}

/// La conversion OpenCC pour une variété et une écriture. Le traditionnel convertit
/// directement vers les formes de la région ; passer par le simplifié abîmerait un texte
/// correct (颱風後 → 台風后).
fn conversion(variety: ChineseVariety, script: ChineseScript) -> Option<BuiltinConfig> {
    match (variety, script) {
        (_, ChineseScript::AsTranscribed) => None,
        (ChineseVariety::Mandarin, ChineseScript::Simplified) => Some(BuiltinConfig::Tw2sp),
        (ChineseVariety::Cantonese, ChineseScript::Simplified) => Some(BuiltinConfig::Hk2s),
        (_, ChineseScript::TraditionalTw) => Some(BuiltinConfig::S2tw),
        (_, ChineseScript::TraditionalHk) => Some(BuiltinConfig::S2hk),
    }
}

/// Le convertisseur OpenCC pour un couple variété et écriture, construit au premier
/// usage puis réutilisé. En construire un analyse ses dictionnaires, ce qui est trop
/// lent pour être répété à chaque mise à jour de l'aperçu en direct. Une construction
/// échouée est mise en cache sous la forme `None`.
fn converter(variety: ChineseVariety, script: ChineseScript) -> Option<&'static OpenCC> {
    static TW2SP: OnceLock<Option<OpenCC>> = OnceLock::new();
    static HK2S: OnceLock<Option<OpenCC>> = OnceLock::new();
    static S2TW: OnceLock<Option<OpenCC>> = OnceLock::new();
    static S2HK: OnceLock<Option<OpenCC>> = OnceLock::new();

    let config = conversion(variety, script)?;
    let cell = match config {
        BuiltinConfig::Tw2sp => &TW2SP,
        BuiltinConfig::Hk2s => &HK2S,
        BuiltinConfig::S2tw => &S2TW,
        _ => &S2HK,
    };

    cell.get_or_init(|| match OpenCC::from_config(config) {
        Ok(converter) => Some(converter),
        Err(e) => {
            error!(
                "Failed to initialize OpenCC converter: {}. Keeping the original script.",
                e
            );
            None
        }
    })
    .as_ref()
}

/// Réécrit `text` dans l'écriture `script`. Échoue en mode ouvert : si OpenCC ne peut
/// pas être initialisé, le texte est renvoyé inchangé.
pub fn convert_chinese_script(
    text: &str,
    variety: ChineseVariety,
    script: ChineseScript,
) -> String {
    match converter(variety, script) {
        Some(converter) => converter.convert(text),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variety_comes_from_the_text_not_the_detected_language() {
        let mixed = "欸我跟你说，结果一打开电脑就发现，Oh my god, I forgot to charge my laptop.";
        for evidence in [
            OutputLanguageEvidence::ModelDetected("en".to_string()),
            OutputLanguageEvidence::TextDetected("en".to_string()),
            OutputLanguageEvidence::UserSelected("en".to_string()),
            OutputLanguageEvidence::Unknown,
        ] {
            assert_eq!(
                chinese_variety_for_text(mixed, &evidence),
                Some(ChineseVariety::Mandarin),
                "{evidence:?}"
            );
        }
        assert_eq!(
            chinese_variety_for_text(
                "佢哋喺度",
                &OutputLanguageEvidence::ModelDetected("yue".to_string())
            ),
            Some(ChineseVariety::Cantonese)
        );
    }

    #[test]
    fn japanese_and_han_free_text_are_left_alone() {
        let unknown = OutputLanguageEvidence::Unknown;
        assert_eq!(chinese_variety_for_text("学校に行きます", &unknown), None);
        assert_eq!(chinese_variety_for_text("コーヒー", &unknown), None);
        assert_eq!(chinese_variety_for_text("Hello, world.", &unknown), None);
        assert_eq!(chinese_variety_for_text("", &unknown), None);
        // Texte uniquement en kanji, mais la langue est le japonais ou le coréen.
        for evidence in [
            OutputLanguageEvidence::UserSelected("ja".to_string()),
            OutputLanguageEvidence::ModelDetected("ja".to_string()),
            OutputLanguageEvidence::ModelDetected("ko".to_string()),
        ] {
            assert_eq!(chinese_variety_for_text("東京大学", &evidence), None);
        }
        // Le point médian katakana seul ne rend pas un texte japonais.
        assert!(chinese_variety_for_text("马克・吐温", &unknown).is_some());
    }

    #[test]
    fn cantonese_uses_hong_kong_tables() {
        // La norme de Hong Kong écrit 裏 là où Taïwan écrit 裡.
        assert_eq!(
            convert_chinese_script(
                "里面",
                ChineseVariety::Cantonese,
                ChineseScript::TraditionalHk
            ),
            "裏面"
        );
        assert_eq!(
            convert_chinese_script("裏面", ChineseVariety::Cantonese, ChineseScript::Simplified),
            "里面"
        );
    }
}
