//! La langue dans laquelle tourne une transcription : la politique Auto du
//! catalogue de modèles, plus les règles « une seule langue » et Toujours.

use serde::Serialize;
use specta::Type;

use crate::managers::model::{canonical_language_code, effective_language, supported_code};
use crate::settings::LanguageDetectionMode;

use super::LanguageSource;

/// Ce qu'un modèle fait des langues, d'après son catalogue ou ses capacités sondées.
pub struct ModelLanguages<'a> {
    /// Les codes propres au modèle ; vide s'il est indépendant de la langue ou inconnu.
    pub languages: &'a [String],
    /// Le modèle détecte la langue lui-même.
    pub detects: bool,
    pub streaming: bool,
}

/// Comment une transcription choisit sa langue, décidé avant tout audio.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Une seule langue, pas de détection.
    Fixed {
        language: String,
        source: LanguageSource,
    },
    /// La détection propre au modèle.
    Native,
    /// Le détecteur de l'app choisit parmi `languages` (les codes du modèle, par ordre
    /// de préférence) ; `allowed` contient l'étiquette du détecteur pour chacune.
    Detect {
        languages: Vec<String>,
        allowed: Vec<String>,
        fallback: DetectFallback,
    },
}

/// Ce qu'utilise un plan de détection quand la détection ne peut pas trancher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectFallback {
    /// La première langue préférée.
    FirstLanguage,
    /// La détection propre au modèle.
    Native,
}

/// Comment Auto fonctionne pour un modèle et les langues que parle la personne.
#[derive(Debug, Clone, PartialEq)]
pub enum AutoLanguage {
    /// Le modèle détecte la langue lui-même.
    Native,
    /// Le modèle n'a qu'une langue, ou une seule des langues de la personne lui convient.
    Single(String),
    /// Le détecteur choisit parmi celles-ci.
    Detect {
        languages: Vec<String>,
        allowed: Vec<String>,
    },
    /// Le détecteur ne sait pas identifier `undetectable`, que le modèle prend en charge.
    /// `compatible` contient toutes les langues parlées que le modèle prend en charge.
    Undetectable {
        compatible: Vec<String>,
        undetectable: Vec<String>,
    },
    /// Aucune des langues parlées ne convient au modèle.
    NoMatch,
}

/// L'étiquette du détecteur pour `language` (`he` → `iw`), s'il en a une.
pub fn detector_label(labels: &[String], language: &str) -> Option<String> {
    let identity = canonical_language_code(&language.to_ascii_lowercase()).to_string();
    labels
        .iter()
        .find(|label| canonical_language_code(&label.to_ascii_lowercase()) == identity)
        .cloned()
}

/// Les langues parlées que ce modèle prend en charge, sous forme de ses propres
/// codes, par ordre de préférence, un par langue.
fn compatible_preferences(languages: &[String], preferred: &[String]) -> Vec<String> {
    let mut compatible: Vec<String> = Vec::new();
    for preference in preferred {
        if let Some(code) = supported_code(preference, languages) {
            let identity = canonical_language_code(code);
            if !compatible
                .iter()
                .any(|c| canonical_language_code(c) == identity)
            {
                compatible.push(code.clone());
            }
        }
    }
    compatible
}

/// Le modèle a plus d'une langue.
fn is_multilingual(languages: &[String]) -> bool {
    languages
        .iter()
        .skip(1)
        .any(|l| canonical_language_code(l) != canonical_language_code(&languages[0]))
}

/// Indique si Auto sur ce modèle a besoin du détecteur de l'app, quelles que soient
/// les langues de la personne (`requiresLanguageDetector`).
pub fn requires_language_detector(model: &ModelLanguages) -> bool {
    !model.detects && is_multilingual(model.languages)
}

pub fn auto_language(
    model: &ModelLanguages,
    preferred: &[String],
    labels: &[String],
) -> AutoLanguage {
    if model.detects {
        return AutoLanguage::Native;
    }
    if !is_multilingual(model.languages) {
        return AutoLanguage::Single(effective_language(
            "auto",
            preferred,
            model.languages,
            false,
        ));
    }
    let compatible = compatible_preferences(model.languages, preferred);
    let allowed: Vec<Option<String>> = compatible
        .iter()
        .map(|language| detector_label(labels, language))
        .collect();
    match compatible.len() {
        0 => AutoLanguage::NoMatch,
        1 => AutoLanguage::Single(compatible[0].clone()),
        _ if allowed.iter().any(Option::is_none) => AutoLanguage::Undetectable {
            undetectable: compatible
                .iter()
                .zip(&allowed)
                .filter(|(_, label)| label.is_none())
                .map(|(language, _)| language.clone())
                .collect(),
            compatible,
        },
        _ => AutoLanguage::Detect {
            languages: compatible,
            allowed: allowed.into_iter().flatten().collect(),
        },
    }
}

/// Le plan d'une transcription. `intent` est la sélection enregistrée (`"auto"`
/// ou un code) ; une langue explicite prise en charge par le modèle l'emporte toujours.
pub fn plan(
    intent: &str,
    preferred: &[String],
    model: &ModelLanguages,
    mode: LanguageDetectionMode,
    labels: &[String],
) -> Plan {
    if model.languages.is_empty() {
        // Indépendant de la langue ou inconnu : le moteur décide, et une intention
        // concrète est transmise pour être filtrée selon le modèle chargé.
        return match intent {
            "auto" => Plan::Native,
            language => Plan::Fixed {
                language: language.to_string(),
                source: LanguageSource::Selected,
            },
        };
    }
    if intent != "auto" {
        if let Some(code) = supported_code(intent, model.languages) {
            return Plan::Fixed {
                language: code.clone(),
                source: LanguageSource::Selected,
            };
        }
    }

    match auto_language(model, preferred, labels) {
        AutoLanguage::Native => {
            if mode == LanguageDetectionMode::Always && !model.streaming {
                let unrestricted = ModelLanguages {
                    detects: false,
                    ..*model
                };
                match auto_language(&unrestricted, preferred, labels) {
                    AutoLanguage::Detect { languages, allowed } => {
                        return Plan::Detect {
                            languages,
                            allowed,
                            fallback: DetectFallback::Native,
                        };
                    }
                    // Limité à une seule langue, Auto est cette langue.
                    AutoLanguage::Single(language) => {
                        return Plan::Fixed {
                            language,
                            source: LanguageSource::Selected,
                        };
                    }
                    _ => {}
                }
            }
            Plan::Native
        }
        AutoLanguage::Single(language) => Plan::Fixed {
            source: if is_multilingual(model.languages) {
                LanguageSource::Selected
            } else {
                LanguageSource::Model
            },
            language,
        },
        AutoLanguage::Detect { languages, allowed } => Plan::Detect {
            languages,
            allowed,
            fallback: DetectFallback::FirstLanguage,
        },
        AutoLanguage::Undetectable { compatible, .. } => Plan::Fixed {
            language: compatible[0].clone(),
            source: LanguageSource::Fallback,
        },
        AutoLanguage::NoMatch => Plan::Fixed {
            language: effective_language("auto", preferred, model.languages, false),
            source: LanguageSource::Fallback,
        },
    }
}

/// Ce que le sélecteur de langue affiche : la langue dans laquelle une transcription
/// va tourner, ou Auto quand c'est décidé à chaque transcription. Dérivé de
/// [`plan`], donc il ne peut pas contredire ce que fait la transcription.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LanguageStatus {
    /// La langue que la personne a choisie.
    Selected { language: String },
    /// Décidé à chaque transcription : la détection propre au modèle, ou celle de l'app.
    Auto,
    /// Auto a besoin du détecteur de l'app, qui n'est pas téléchargé ; `fallback` (la
    /// première langue préférée) sert en attendant.
    DetectorMissing { fallback: String },
    /// Auto ne peut pas fonctionner ici ; `language` est utilisée à la place.
    AutoUnavailable {
        language: String,
        reason: AutoUnavailableReason,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutoUnavailableReason {
    /// Une seule des langues de la personne (ou une seule tout court) convient au modèle.
    OneLanguage,
    /// Le détecteur ne sait pas identifier ces langues parlées.
    Undetectable { languages: Vec<String> },
    /// Aucune des langues de la personne ne convient au modèle.
    NoMatch,
}

pub fn status(
    intent: &str,
    preferred: &[String],
    model: &ModelLanguages,
    mode: LanguageDetectionMode,
    labels: &[String],
    detector_ready: bool,
) -> LanguageStatus {
    let explicit = intent != "auto"
        && (model.languages.is_empty() || supported_code(intent, model.languages).is_some());
    match plan(intent, preferred, model, mode, labels) {
        Plan::Native => LanguageStatus::Auto,
        Plan::Detect {
            languages,
            fallback: DetectFallback::FirstLanguage,
            ..
        } if !detector_ready => LanguageStatus::DetectorMissing {
            fallback: languages[0].clone(),
        },
        Plan::Detect { .. } => LanguageStatus::Auto,
        Plan::Fixed { language, .. } if explicit => LanguageStatus::Selected { language },
        Plan::Fixed { language, .. } => LanguageStatus::AutoUnavailable {
            reason: match auto_language(model, preferred, labels) {
                AutoLanguage::Undetectable { undetectable, .. } => {
                    AutoUnavailableReason::Undetectable {
                        languages: undetectable,
                    }
                }
                AutoLanguage::NoMatch => AutoUnavailableReason::NoMatch,
                _ => AutoUnavailableReason::OneLanguage,
            },
            language,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AutoUnavailableReason::{NoMatch, OneLanguage, Undetectable};
    use DetectFallback::{FirstLanguage, Native};
    use LanguageDetectionMode::{Always, WhenNeeded};
    use LanguageSource::{Fallback, Model, Selected};

    fn codes(list: &str) -> Vec<String> {
        list.split_whitespace().map(String::from).collect()
    }

    const LABELS: &str = "de en es fr iw ja zh";

    fn model(languages: &[String], detects: bool, streaming: bool) -> ModelLanguages<'_> {
        ModelLanguages {
            languages,
            detects,
            streaming,
        }
    }

    fn plan_on(
        model: &ModelLanguages,
        intent: &str,
        spoken: &str,
        mode: LanguageDetectionMode,
    ) -> Plan {
        plan(intent, &codes(spoken), model, mode, &codes(LABELS))
    }

    fn fixed(language: &str, source: LanguageSource) -> Plan {
        Plan::Fixed {
            language: language.into(),
            source,
        }
    }

    fn detect(languages: &str, allowed: &str, fallback: DetectFallback) -> Plan {
        Plan::Detect {
            languages: codes(languages),
            allowed: codes(allowed),
            fallback,
        }
    }

    #[test]
    fn needs_the_detector_only_without_native_multilingual_detection() {
        let (multi, one) = (codes("en de"), codes("en"));
        assert!(requires_language_detector(&model(&multi, false, false)));
        assert!(!requires_language_detector(&model(&multi, true, false)));
        assert!(!requires_language_detector(&model(&one, false, false)));
    }

    #[test]
    fn plans_the_language_without_native_detection() {
        let languages = codes("en he fr yue");
        let canary = model(&languages, false, false);
        // Les langues parlées qu'il prend en charge, dans l'ordre, sous forme d'étiquettes du détecteur.
        let both = detect("he en", "iw en", FirstLanguage);
        assert_eq!(plan_on(&canary, "auto", "he ja en", WhenNeeded), both);
        assert_eq!(
            plan_on(&canary, "auto", "ja fr", WhenNeeded),
            fixed("fr", Selected)
        );
        assert_eq!(
            plan_on(&canary, "auto", "yue en", WhenNeeded),
            fixed("yue", Fallback)
        );
        assert_eq!(
            plan_on(&canary, "auto", "ja", WhenNeeded),
            fixed("en", Fallback)
        );
        assert_eq!(
            plan_on(&canary, "fr", "he en", Always),
            fixed("fr", Selected)
        );

        let english = codes("en");
        let parakeet = model(&english, false, false);
        assert_eq!(
            plan_on(&parakeet, "auto", "de en", Always),
            fixed("en", Model)
        );
    }

    #[test]
    fn native_detection_is_kept_unless_always_and_not_streaming() {
        let languages = codes("en de");
        let whisper = model(&languages, true, false);
        let always = detect("en de", "en de", Native);
        assert_eq!(plan_on(&whisper, "auto", "en de", WhenNeeded), Plan::Native);
        assert_eq!(plan_on(&whisper, "auto", "en de", Always), always);
        assert_eq!(plan_on(&whisper, "auto", "en", WhenNeeded), Plan::Native);
        assert_eq!(
            plan_on(&whisper, "auto", "en ja", Always),
            fixed("en", Selected)
        );
        let streaming = model(&languages, true, true);
        assert_eq!(plan_on(&streaming, "auto", "en de", Always), Plan::Native);
        assert_eq!(plan_on(&streaming, "auto", "en", Always), Plan::Native);
    }

    #[test]
    fn status_shows_what_transcription_does() {
        let languages = codes("en de fr yue");
        let canary = model(&languages, false, false);
        let labels = codes(LABELS);
        let auto = |spoken: &str, ready| {
            status("auto", &codes(spoken), &canary, WhenNeeded, &labels, ready)
        };
        let unavailable = |language: &str, reason| LanguageStatus::AutoUnavailable {
            language: language.into(),
            reason,
        };
        let missing = LanguageStatus::DetectorMissing {
            fallback: "de".into(),
        };
        let undetectable = Undetectable {
            languages: codes("yue"),
        };
        assert_eq!(auto("de en", true), LanguageStatus::Auto);
        assert_eq!(auto("de en", false), missing);
        assert_eq!(auto("fr ja", true), unavailable("fr", OneLanguage));
        assert_eq!(auto("yue en", true), unavailable("yue", undetectable));
        assert_eq!(auto("ja", true), unavailable("en", NoMatch));
    }
}
