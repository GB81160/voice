//! Identification de la langue à partir du texte, filtrée par un seuil de confiance.
//!
//! Indice de dernier recours pour la suppression des mots de remplissage et la
//! conversion d'écriture chinoise, quand ni la langue choisie par l'utilisateur ni
//! le modèle de transcription n'identifient la langue de sortie. La détection se
//! limite aux langues que le modèle actif peut produire et échoue en mode fermé :
//! le moindre doute renvoie `None`, que les appelants traitent comme une langue
//! de sortie inconnue.

use whatlang::{Detector, Lang};

/// Confiance whatlang minimale (0,0 à 1,0) pour accepter une détection, en plus de
/// l'heuristique `is_reliable()` propre à whatlang. Une mauvaise langue acceptée peut
/// réintroduire la suppression de vrais mots (par exemple « um » en portugais), donc
/// le seuil est volontairement strict : calibré sur environ 8 000 phrases courtes de
/// Tatoeba dans les 16 langues ayant un profil de remplissage, `is_reliable() &&
/// confidence >= 0.9` se déclenche sur environ 66 % des phrases avec 99,9 % de
/// précision (langues à écriture distincte : environ 100 %, langues en alphabet
/// latin : 22 à 64 %). Une détection manquée saute seulement la suppression filtrée
/// des mots de remplissage ; le niveau universel s'applique toujours.
const MIN_CONFIDENCE: f64 = 0.9;

/// Convertit un code de langue de modèle en enum ISO 639-3 de whatlang.
///
/// Les métadonnées des modèles peuvent utiliser ISO 639-1, ISO 639-3, ou des
/// étiquettes régionales et d'écriture de style BCP-47. Les profils de remplissage
/// ne s'intéressent qu'à la langue principale : `pt-BR`/`PT_br` se normalisent donc
/// en `pt` et `zh-Hant` en `zh`. Whatlang représente le mandarin par `cmn`, qui n'a
/// pas de forme ISO 639-1.
fn whatlang_lang_for_model_code(code: &str) -> Option<Lang> {
    let primary = code
        .trim()
        .split(&['-', '_'][..])
        .next()?
        .to_ascii_lowercase();

    if primary == "zh" {
        return Some(Lang::Cmn);
    }

    let language = match primary.len() {
        2 => isolang::Language::from_639_1(&primary)?,
        3 => isolang::Language::from_639_3(&primary)?,
        _ => return None,
    };

    Lang::from_code(language.to_639_3())
}

fn iso639_1_for_whatlang(lang: Lang) -> Option<&'static str> {
    match lang {
        Lang::Cmn => Some("zh"),
        other => isolang::Language::from_639_3(other.code())?.to_639_1(),
    }
}

/// Détecte la langue du texte transcrit, limitée aux langues que le modèle peut
/// produire. Renvoie un code ISO 639-1 seulement pour une détection fiable et de
/// haute confiance ; `None` sinon.
pub fn detect_output_language(text: &str, supported_languages: &[String]) -> Option<String> {
    // Les codes que whatlang ne sait pas représenter (par exemple le maltais dans la
    // liste de Parakeet V3, le cantonais dans celle de SenseVoice) sont écartés plutôt
    // que de désactiver la détection pour tout le modèle. Un texte dans une langue
    // écartée ne cause du tort que s'il franchit le seuil de confiance comme en, de ou
    // fr (les seuls profils de remplissage filtrés), ce qui est le même risque d'erreur
    // que le seuil absorbe déjà pour les confusions internes à la liste, comme pt et es.
    let allowlist: Vec<Lang> = supported_languages
        .iter()
        .filter_map(|code| whatlang_lang_for_model_code(code))
        .collect();

    let detector = if supported_languages.is_empty() {
        // Aucune métadonnée publiée signifie aucune contrainte, pas aucune détection.
        Detector::new()
    } else if allowlist.is_empty() {
        // Des métadonnées existent mais aucune n'est représentable : toute détection
        // nommerait une langue que le modèle ne peut pas produire.
        return None;
    } else {
        Detector::with_allowlist(allowlist)
    };
    let info = detector.detect(text)?;
    if !info.is_reliable() || info.confidence() < MIN_CONFIDENCE {
        return None;
    }

    iso639_1_for_whatlang(info.lang()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn langs(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn detects_portuguese_sentence_containing_um() {
        let detected = detect_output_language(
            "eu vi um carro na rua ontem de manhã quando fui ao mercado",
            &langs(&["en", "pt", "es"]),
        );
        assert_eq!(detected.as_deref(), Some("pt"));
    }

    #[test]
    fn short_ambiguous_text_returns_none() {
        let detected = detect_output_language("um ok", &langs(&["en", "pt"]));
        assert_eq!(detected, None);
    }

    #[test]
    fn normalizes_model_language_codes() {
        assert_eq!(whatlang_lang_for_model_code("pt-BR"), Some(Lang::Por));
        assert_eq!(whatlang_lang_for_model_code("PT_br"), Some(Lang::Por));
        assert_eq!(whatlang_lang_for_model_code("eng"), Some(Lang::Eng));
        assert_eq!(whatlang_lang_for_model_code("zh-Hant"), Some(Lang::Cmn));
        assert_eq!(iso639_1_for_whatlang(Lang::Cmn), Some("zh"));
    }

    #[test]
    fn regional_allowlist_preserves_portuguese_detection() {
        let detected = detect_output_language(
            "eu vi um carro na rua ontem de manhã quando fui ao mercado",
            &langs(&["en", "pt-BR"]),
        );
        assert_eq!(detected.as_deref(), Some("pt"));
    }

    #[test]
    fn unmappable_codes_are_dropped_not_fatal() {
        // SenseVoice liste le cantonais (`yue`), que whatlang ne sait pas représenter ;
        // la détection doit quand même fonctionner pour les langues représentables.
        let detected = detect_output_language(
            "um so the weather forecast said it would probably rain throughout the whole weekend",
            &langs(&["zh", "yue", "en", "ja", "ko"]),
        );
        assert_eq!(detected.as_deref(), Some("en"));
    }

    #[test]
    fn parakeet_v3_language_list_still_detects() {
        // Les métadonnées de Parakeet V3 incluent le maltais (`mt`), non représentable
        // dans whatlang ; les 24 autres langues doivent rester détectables.
        let parakeet_v3 = langs(&[
            "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv",
            "lt", "mt", "pl", "pt", "ro", "sk", "sl", "es", "sv", "ru", "uk",
        ]);
        let detected = detect_output_language(
            "eu vi um carro na rua ontem de manhã quando fui ao mercado",
            &parakeet_v3,
        );
        assert_eq!(detected.as_deref(), Some("pt"));
    }

    #[test]
    fn fully_unmappable_metadata_fails_closed() {
        // Si rien de ce que produit le modèle n'est représentable, toute réponse nommerait
        // une langue que le modèle ne peut pas produire.
        let text = "eu vi um carro na rua ontem de manhã quando fui ao mercado";
        assert_eq!(detect_output_language(text, &langs(&["yue"])), None);
    }

    #[test]
    fn missing_metadata_detects_unconstrained() {
        let detected = detect_output_language(
            "eu vi um carro na rua ontem de manhã quando fui ao mercado",
            &[],
        );
        assert_eq!(detected.as_deref(), Some("pt"));
    }
}
