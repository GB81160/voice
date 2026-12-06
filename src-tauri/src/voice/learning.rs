//! « Apprendre de tes corrections » (PRD P1, dictionnaire).
//!
//! Après un collage, Voice lit le champ qui a le focus via UI Automation, puis
//! le surveille pendant 30 s. Quand l'utilisateur remplace un mot collé par un mot
//! proche (« Kali doc » → « Kalidoc »), la barre propose de l'ajouter au
//! dictionnaire (événement `dictionary-suggestion`, « Ajouter » appelle
//! `dictionary_accept_suggestion`).
//!
//! La comparaison mot à mot et la temporisation sont pures et testées ici. La lecture
//! du champ est propre à Windows et au mieux : un champ sans motif texte ni
//! valeur, un champ de mot de passe, ou un champ dont le texte ne contient pas
//! le texte collé n'est pas surveillé. Ni le texte du champ ni les mots ne sont
//! jamais journalisés, seulement des longueurs.

use serde::Serialize;
use specta::Type;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tauri::AppHandle;

/// Délai après un collage pendant lequel une correction compte.
pub const WATCH_WINDOW: Duration = Duration::from_secs(30);
/// Le champ doit rester inchangé aussi longtemps avant d'être comparé : l'utilisateur
/// ne tape plus le mot.
pub const STABLE_FOR: Duration = Duration::from_millis(1200);
/// Fréquence de lecture du champ.
pub const POLL: Duration = Duration::from_millis(400);
/// Texte de champ le plus long lu (en caractères).
pub const MAX_FIELD_CHARS: i32 = 20_000;
/// Un remplacement est « proche » à partir de cette similarité de Levenshtein normalisée.
pub const MIN_SIMILARITY: f64 = 0.5;
/// Au plus ce nombre de mots entendus remplacés par un seul (« Kali doc »).
pub const MAX_HEARD_WORDS: usize = 3;

/// Un mot que l'utilisateur a corrigé après un collage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Correction {
    /// Ce que l'utilisateur a écrit à la place.
    pub word: String,
    /// Ce que Voice avait collé.
    pub heard: String,
}

/// Contenu de l'événement `dictionary-suggestion`, pour la notification de la barre
/// avec une action « Ajouter ».
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct DictionarySuggestion {
    /// Le mot à ajouter.
    pub word: String,
    /// La forme entendue qu'il corrige (le `replacementOf` du dictionnaire).
    pub replacement_of: String,
    /// Texte français de la notification.
    pub message: String,
}

impl DictionarySuggestion {
    #[must_use]
    pub fn new(correction: Correction) -> Self {
        let message = format!("Ajouter « {} » au dictionnaire ?", correction.word);
        Self {
            word: correction.word,
            replacement_of: correction.heard,
            message,
        }
    }
}

/// Mots de `text` : découpés sur les espaces, ponctuation retirée aux deux bouts
/// (les apostrophes et traits d'union internes restent : « aujourd'hui », « Jean-Luc »).
#[must_use]
pub fn words(text: &str) -> Vec<&str> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect()
}

fn key(word: &str) -> String {
    word.to_lowercase()
}

/// Où `needle` apparaît comme suite de mots dans `haystack` (casse ignorée).
fn runs(haystack: &[&str], needle: &[&str]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let needle: Vec<String> = needle.iter().map(|w| key(w)).collect();
    (0..=haystack.len() - needle.len())
        .filter(|&start| {
            haystack[start..start + needle.len()]
                .iter()
                .zip(&needle)
                .all(|(a, b)| key(a) == *b)
        })
        .collect()
}

/// Indique si le texte du champ contient le texte collé, mot pour mot.
#[must_use]
pub fn contains_pasted(field: &str, pasted: &str) -> bool {
    !runs(&words(field), &words(pasted)).is_empty()
}

/// Met en majuscule la première lettre seulement.
fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect()
    })
}

/// La correction entre le champ juste après le collage (`before`) et
/// maintenant (`after`), si l'utilisateur a remplacé un à trois mots collés par un
/// mot proche.
///
/// Pas une correction : du texte ajouté ou supprimé, plusieurs mots réécrits, un
/// mot loin de ce qui a été entendu (« chat » → « chien »), un changement hors
/// du texte collé, ou une majuscule seulement au début (« bonjour » →
/// « Bonjour », un début de phrase plutôt qu'un nom).
#[must_use]
pub fn detect_correction(pasted: &str, before: &str, after: &str) -> Option<Correction> {
    let old_words = words(before);
    let new_words = words(after);
    let prefix = old_words
        .iter()
        .zip(&new_words)
        .take_while(|(a, b)| a == b)
        .count();
    let max_suffix = old_words.len().min(new_words.len()) - prefix;
    let suffix = old_words
        .iter()
        .rev()
        .zip(new_words.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    let heard = &old_words[prefix..old_words.len() - suffix];
    let written = &new_words[prefix..new_words.len() - suffix];
    let [word] = written else {
        return None;
    };
    if heard.is_empty() || heard.len() > MAX_HEARD_WORDS {
        return None;
    }

    // Le changement doit tomber dans le texte collé.
    let pasted_words = words(pasted);
    let inside = runs(&old_words, &pasted_words)
        .into_iter()
        .any(|start| start <= prefix && prefix + heard.len() <= start + pasted_words.len());
    if !inside {
        return None;
    }

    if word.chars().count() < 2 || !word.chars().any(char::is_alphabetic) {
        return None;
    }

    let heard_joined: String = heard.concat();
    let heard_text = heard.join(" ");
    if key(&heard_joined) == key(word) {
        // Mêmes lettres : seul un changement de casse significatif compte.
        let sentence_start =
            heard.len() == 1 && (*word == capitalized(heard[0]) || *word == key(heard[0]));
        if heard.len() == 1 && (heard[0] == *word || sentence_start) {
            return None;
        }
    } else if strsim::normalized_levenshtein(&key(&heard_joined), &key(word)) < MIN_SIMILARITY {
        return None;
    }

    Some(Correction {
        word: (*word).to_owned(),
        heard: heard_text,
    })
}

/// Ce que fait le surveillant après avoir lu le champ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Continuer à lire.
    Wait,
    /// Le texte a changé et il est stable depuis [`STABLE_FOR`] : le comparer.
    Compare(String),
    /// La fenêtre de temps est écoulée.
    Stop,
}

/// Temporise le texte du champ : un changement est comparé une fois que l'utilisateur
/// a cessé de taper. Pure : reçoit l'heure en paramètre.
#[derive(Debug)]
pub struct Watch {
    started: Instant,
    snapshot: String,
    last: String,
    changed_at: Option<Instant>,
}

impl Watch {
    /// Commence à surveiller un champ dont le texte juste après le collage est
    /// `snapshot`.
    #[must_use]
    pub fn new(started: Instant, snapshot: String) -> Self {
        Self {
            started,
            last: snapshot.clone(),
            snapshot,
            changed_at: None,
        }
    }

    /// Le texte du champ après le collage.
    #[must_use]
    pub fn snapshot(&self) -> &str {
        &self.snapshot
    }

    /// Fournit une lecture du champ faite à `now`.
    pub fn observe(&mut self, now: Instant, text: &str) -> Step {
        if text != self.last {
            text.clone_into(&mut self.last);
            self.changed_at = (text != self.snapshot).then_some(now);
        }
        match self.changed_at {
            Some(at) if now.duration_since(at) >= STABLE_FOR => {
                self.changed_at = None;
                Step::Compare(self.last.clone())
            }
            // Un changement fait dans la fenêtre de temps peut se stabiliser juste après.
            Some(at) if at.duration_since(self.started) <= WATCH_WINDOW => Step::Wait,
            _ if now.duration_since(self.started) > WATCH_WINDOW => Step::Stop,
            _ => Step::Wait,
        }
    }
}

/// Incrémenté par chaque collage : un surveillant plus ancien s'arrête.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Commence à surveiller le champ qui a le focus après le collage de `pasted`, quand
/// le réglage est activé. Rend la main aussitôt.
pub fn watch_after_paste(app: &AppHandle, pasted: &str) {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    if !crate::settings::get_settings(app).learn_from_corrections || words(pasted).is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        let app = app.clone();
        let pasted = pasted.to_owned();
        let spawned = std::thread::Builder::new()
            .name("voice-learning".into())
            .spawn(move || {
                let current = || GENERATION.load(Ordering::SeqCst) == generation;
                if let Some(correction) = windows_impl::watch(&pasted, current) {
                    suggest(&app, correction);
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "surveillance des corrections impossible");
        }
    }
    #[cfg(not(windows))]
    let _ = generation;
}

/// Propose la correction sauf si le dictionnaire a déjà le mot.
#[cfg(windows)]
fn suggest(app: &AppHandle, correction: Correction) {
    use std::sync::Arc;
    use tauri::Manager;
    use tauri_specta::Event;

    if let Some(store) = app.try_state::<Arc<crate::voice::store::VoiceStore>>() {
        match store.dictionary() {
            Ok(entries) => {
                let known = entries
                    .iter()
                    .any(|e| key(&e.word) == key(&correction.word));
                if known {
                    tracing::debug!("correction déjà au dictionnaire");
                    return;
                }
            }
            Err(error) => tracing::debug!(%error, "dictionnaire illisible"),
        }
    }
    tracing::info!(
        chars = correction.word.chars().count(),
        "correction repérée : ajout au dictionnaire proposé"
    );
    if let Err(error) = DictionarySuggestion::new(correction).emit(app) {
        tracing::warn!(%error, "proposition de dictionnaire non envoyée");
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::{detect_correction, Correction, Step, Watch, MAX_FIELD_CHARS, POLL};
    use std::time::{Duration, Instant};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
        IUIAutomationValuePattern, UIA_TextPatternId, UIA_ValuePatternId,
    };

    /// La cible dispose de ce délai pour afficher le texte collé.
    const SNAPSHOT_TRIES: u32 = 5;
    const SNAPSHOT_WAIT: Duration = Duration::from_millis(200);

    struct ComGuard;

    impl Drop for ComGuard {
        fn drop(&mut self) {
            // SAFETY: apparié avec le CoInitializeEx réussi dans `watch`,
            // sur ce même thread.
            unsafe { CoUninitialize() };
        }
    }

    /// Le champ qui a le focus, sauf si c'est un champ de mot de passe.
    fn focused() -> windows::core::Result<Option<IUIAutomationElement>> {
        // SAFETY: appels COM sur des interfaces possédées ici ; COM est initialisé sur
        // ce thread (voir `watch`).
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let element = automation.GetFocusedElement()?;
            if element.CurrentIsPassword()?.as_bool() {
                return Ok(None);
            }
            Ok(Some(element))
        }
    }

    /// Le texte du champ : son document (Word, Bloc-notes, éditeurs), sinon sa
    /// valeur (champs d'une ligne, navigateurs).
    fn read(element: &IUIAutomationElement) -> Option<String> {
        // SAFETY: appels COM sur un élément obtenu sur ce thread.
        unsafe {
            if let Ok(pattern) =
                element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            {
                if let Ok(text) = pattern
                    .DocumentRange()
                    .and_then(|range| range.GetText(MAX_FIELD_CHARS))
                {
                    return Some(text.to_string());
                }
            }
            element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|pattern| pattern.CurrentValue())
                .ok()
                .map(|value| value.to_string())
        }
    }

    /// Surveille le champ qui a le focus ; la correction trouvée, s'il y en a une.
    pub fn watch(pasted: &str, current: impl Fn() -> bool) -> Option<Correction> {
        // SAFETY: initialise COM pour ce thread de travail seulement ; défait par
        // `ComGuard` avant qu'il se termine.
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if init.is_err() {
            tracing::debug!(code = init.0, "COM indisponible : corrections non suivies");
            return None;
        }
        let _com = ComGuard;
        let element = match focused() {
            Ok(Some(element)) => element,
            Ok(None) => {
                tracing::debug!("champ protégé : corrections non suivies");
                return None;
            }
            Err(error) => {
                tracing::debug!(%error, "aucun champ focalisé lisible");
                return None;
            }
        };

        // La cible applique Ctrl+V de façon asynchrone : attendre le texte.
        let mut snapshot = None;
        for _ in 0..SNAPSHOT_TRIES {
            std::thread::sleep(SNAPSHOT_WAIT);
            if !current() {
                return None;
            }
            match read(&element) {
                Some(text) if super::contains_pasted(&text, pasted) => {
                    snapshot = Some(text);
                    break;
                }
                Some(_) => {}
                None => {
                    tracing::debug!("champ sans texte lisible : corrections non suivies");
                    return None;
                }
            }
        }
        let Some(snapshot) = snapshot else {
            tracing::debug!("texte collé introuvable dans le champ");
            return None;
        };
        tracing::debug!(
            chars = snapshot.chars().count(),
            "champ lu après le collage, corrections suivies 30 s"
        );

        let mut watch = Watch::new(Instant::now(), snapshot);
        loop {
            std::thread::sleep(POLL);
            if !current() {
                return None;
            }
            let Some(text) = read(&element) else {
                // Le champ a disparu (fenêtre fermée).
                return None;
            };
            match watch.observe(Instant::now(), &text) {
                Step::Wait => {}
                Step::Stop => return None,
                Step::Compare(text) => {
                    if let Some(correction) = detect_correction(pasted, watch.snapshot(), &text) {
                        return Some(correction);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASTED: &str = "Je teste kali doc et Webi nox demain.";

    #[allow(clippy::unnecessary_wraps)] // comparé avec `detect_correction`
    fn correction(word: &str, heard: &str) -> Option<Correction> {
        Some(Correction {
            word: word.to_owned(),
            heard: heard.to_owned(),
        })
    }

    #[test]
    fn words_drop_punctuation_but_keep_inner_marks() {
        assert_eq!(
            words("« Bonjour, Jean-Luc ! » aujourd'hui…"),
            vec!["Bonjour", "Jean-Luc", "aujourd'hui"]
        );
        assert_eq!(words(" … ! "), Vec::<&str>::new());
    }

    #[test]
    fn a_single_word_replaced_by_a_close_one_is_a_correction() {
        let before = "Salut Marc, on parle de sur cart demain.";
        let after = "Salut Marc, on parle de SureCart demain.";
        assert_eq!(
            detect_correction("on parle de sur cart demain.", before, after),
            correction("SureCart", "sur cart")
        );
        let before = format!("Notes : {PASTED}");
        let after = before.replace("kali doc", "Kalidoc");
        assert_eq!(
            detect_correction(PASTED, &before, &after),
            correction("Kalidoc", "kali doc")
        );
    }

    #[test]
    fn joined_words_with_new_capitals_count() {
        let after = PASTED.replace("Webi nox", "Webinox");
        assert_eq!(
            detect_correction(PASTED, PASTED, &after),
            correction("Webinox", "Webi nox")
        );
        let after = PASTED.replace("kali doc", "kalidok");
        assert_eq!(
            detect_correction(PASTED, PASTED, &after),
            correction("kalidok", "kali doc")
        );
    }

    #[test]
    fn a_far_word_is_a_rewrite_not_a_correction() {
        let before = "Le chat dort.";
        let after = "Le chien dort.";
        assert_eq!(detect_correction(before, before, after), None);
    }

    #[test]
    fn a_capital_at_the_start_is_not_a_name() {
        let before = "bonjour Marc";
        assert_eq!(detect_correction(before, before, "Bonjour Marc"), None);
        // Une majuscule à l'intérieur du mot, si.
        assert_eq!(
            detect_correction("le webinox", "le webinox", "le WebInox"),
            correction("WebInox", "webinox")
        );
    }

    #[test]
    fn added_removed_or_rewritten_text_is_ignored() {
        // Texte tapé après le collage.
        assert_eq!(
            detect_correction(PASTED, PASTED, &format!("{PASTED} Merci")),
            None
        );
        // Un mot supprimé.
        assert_eq!(
            detect_correction(PASTED, PASTED, &PASTED.replace("demain", "")),
            None
        );
        // Deux mots réécrits en deux.
        assert_eq!(
            detect_correction(PASTED, PASTED, &PASTED.replace("teste ubi", "testerai Ubi")),
            None
        );
        // Aucun changement.
        assert_eq!(detect_correction(PASTED, PASTED, PASTED), None);
        // Ponctuation seulement.
        assert_eq!(
            detect_correction(PASTED, PASTED, &PASTED.replace("demain.", "demain !")),
            None
        );
    }

    #[test]
    fn a_change_outside_the_pasted_text_is_ignored() {
        let before = format!("Brouillon de Lucie. {PASTED}");
        let after = before.replace("Lucie", "Lucile");
        assert_eq!(detect_correction(PASTED, &before, &after), None);
    }

    #[test]
    fn numbers_and_single_letters_are_not_learned() {
        let before = "rendez-vous à dix heures";
        assert_eq!(
            detect_correction(before, before, "rendez-vous à 10 heures"),
            None
        );
        assert_eq!(detect_correction("il a", "il a", "il à"), None);
    }

    #[test]
    fn contains_pasted_ignores_case_and_punctuation() {
        assert!(contains_pasted(
            "Bonjour. Je teste Kali doc, et Webi nox demain !",
            PASTED
        ));
        assert!(!contains_pasted("Rien à voir", PASTED));
        assert!(!contains_pasted("Rien", ""));
    }

    #[test]
    fn the_suggestion_speaks_french() {
        let suggestion = DictionarySuggestion::new(Correction {
            word: "Kalidoc".into(),
            heard: "kali doc".into(),
        });
        assert_eq!(suggestion.message, "Ajouter « Kalidoc » au dictionnaire ?");
        let json = serde_json::to_value(&suggestion).unwrap();
        assert_eq!(json["replacementOf"], "kali doc");
    }

    #[test]
    fn a_change_is_compared_once_the_user_stops_typing() {
        let t0 = Instant::now();
        let mut watch = Watch::new(t0, "abc".into());
        assert_eq!(watch.observe(t0 + POLL, "abc"), Step::Wait);
        assert_eq!(
            watch.observe(t0 + Duration::from_secs(2), "abX"),
            Step::Wait
        );
        // Toujours en train de taper : le chrono repart.
        assert_eq!(
            watch.observe(t0 + Duration::from_secs(3), "abXY"),
            Step::Wait
        );
        assert_eq!(
            watch.observe(t0 + Duration::from_millis(3900), "abXY"),
            Step::Wait
        );
        assert_eq!(
            watch.observe(t0 + Duration::from_millis(4200), "abXY"),
            Step::Compare("abXY".into())
        );
        // Comparé une fois, puis attend un autre changement.
        assert_eq!(
            watch.observe(t0 + Duration::from_secs(5), "abXY"),
            Step::Wait
        );
    }

    #[test]
    fn going_back_to_the_pasted_text_cancels_the_change() {
        let t0 = Instant::now();
        let mut watch = Watch::new(t0, "abc".into());
        assert_eq!(watch.observe(t0 + Duration::from_secs(1), "ab"), Step::Wait);
        assert_eq!(
            watch.observe(t0 + Duration::from_secs(2), "abc"),
            Step::Wait
        );
        assert_eq!(
            watch.observe(t0 + Duration::from_secs(4), "abc"),
            Step::Wait
        );
    }

    #[test]
    fn the_watch_ends_after_thirty_seconds_unless_a_change_is_settling() {
        let t0 = Instant::now();
        let mut watch = Watch::new(t0, "abc".into());
        assert_eq!(
            watch.observe(t0 + Duration::from_secs(31), "abc"),
            Step::Stop
        );

        let mut late = Watch::new(t0, "abc".into());
        assert_eq!(
            late.observe(t0 + Duration::from_secs(29), "abX"),
            Step::Wait
        );
        assert_eq!(
            late.observe(t0 + Duration::from_secs(30), "abX"),
            Step::Wait
        );
        assert_eq!(
            late.observe(t0 + Duration::from_millis(30_300), "abX"),
            Step::Compare("abX".into())
        );
        assert_eq!(
            late.observe(t0 + Duration::from_secs(31), "abX"),
            Step::Stop
        );
    }
}
