//! Ce qui arrive à une dictée entre la reconnaissance vocale et le collage :
//! snippets, corrections du dictionnaire, puis le nettoyage par le LLM local dans le ton
//! de l'app dans laquelle on dicte. Aussi le mode commande, qui envoie une
//! instruction parlée et le texte sélectionné au même LLM.
//!
//! `crate::actions` y fait appel en trois points : [`begin`] quand l'enregistrement
//! démarre, [`upgrade_to_command`] quand Shift rejoint le raccourci, et
//! [`finish_dictation`] / [`run_command`] une fois la transcription prête.
//! Tout échec du LLM se replie sur le texte sans nettoyage : une
//! dictée n'est jamais perdue parce que le modèle est lent ou absent.

use crate::voice::bar;
use crate::voice::llm::{self, output, prompt, LlmError, LlmManager};
use crate::voice::selection::{PendingSelection, Selection};
use crate::voice::store::dictionary::{self, DictionaryEntry};
use crate::voice::store::matching::{fold_char, is_word_char};
use crate::voice::store::snippets::{self, Protected, Snippet};
use crate::voice::store::style::{self, StyleCleanupLevel, StyleFamily, StyleTone};
use crate::voice::store::VoiceStore;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// Attente maximale de la requête de nettoyage avant que le texte parte tel quel
/// (PRD §4). Elle commence une fois le serveur prêt : un serveur qui charge encore son
/// modèle est d'abord attendu (`llm::manager::STARTUP_WAIT`, barre en
/// « formatting »), et seul un serveur qui échoue envoie aussitôt le texte brut.
pub const CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);
/// Attente maximale d'une réponse du mode commande : elle peut réécrire une longue sélection.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// Attente maximale, après l'instruction, pour que la lecture de la sélection se termine.
const SELECTION_WAIT: Duration = Duration::from_secs(2);

/// Fins parlées qui appuient sur Entrée après le collage (normalisées : minuscules,
/// sans accents).
const PRESS_ENTER_PHRASES: [&str; 4] = [
    "appuie sur entree",
    "appuyer sur entree",
    "appuyez sur entree",
    "appuie sur la touche entree",
];

/// Un enregistrement, de l'appui sur le raccourci jusqu'au collage.
pub struct Session {
    /// L'enregistrement est une instruction du mode commande.
    pub command: bool,
    /// Exécutable de l'app qui avait le focus au début de l'enregistrement.
    pub app_exe: Option<String>,
    selection: Option<PendingSelection>,
}

/// Indique si le prochain enregistrement relève du mode commande (réglé par le coordinateur
/// juste avant qu'il lance l'enregistrement).
static NEXT_COMMAND: AtomicBool = AtomicBool::new(false);
/// Indique si le dernier enregistrement relève du mode commande, pour la barre (la valeur reste
/// active pendant que l'instruction est transcrite et envoyée, après [`take`]).
static COMMAND_ACTIVE: AtomicBool = AtomicBool::new(false);
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn session_slot() -> MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marque si l'enregistrement sur le point de démarrer relève du mode commande.
pub fn set_next_command(command: bool) {
    NEXT_COMMAND.store(command, Ordering::SeqCst);
}

/// Ouvre la session d'un enregistrement qui vient de démarrer : note l'app qui a
/// le focus, commence à lire la sélection pour le mode commande et préchauffe le LLM
/// pendant que l'utilisateur parle.
pub fn begin(app: &AppHandle) {
    let command = NEXT_COMMAND.swap(false, Ordering::SeqCst);
    COMMAND_ACTIVE.store(command, Ordering::SeqCst);
    crate::voice::spacing::memory::note_dictation_start();
    crate::voice::focus::note_dictation_start();
    let selection = command.then(|| PendingSelection::start(app));
    let app_exe = crate::voice::context::foreground_exe_name();
    tracing::debug!(
        command,
        app = app_exe.as_deref().unwrap_or("?"),
        "session de dictée ouverte"
    );
    *session_slot() = Some(Session {
        command,
        app_exe,
        selection,
    });
    if command || TextContext::load(app).level != StyleCleanupLevel::None {
        prewarm(app);
    }
}

/// Transforme l'enregistrement en cours en instruction du mode commande (Shift a été
/// enfoncé après Ctrl+Win). Renvoie false quand aucun enregistrement ne tourne.
pub fn upgrade_to_command(app: &AppHandle) -> bool {
    let mut slot = session_slot();
    let Some(session) = slot.as_mut() else {
        return false;
    };
    if !session.command {
        session.command = true;
        COMMAND_ACTIVE.store(true, Ordering::SeqCst);
        session.selection = Some(PendingSelection::start(app));
        prewarm(app);
        tracing::debug!("session passée en mode commande");
    }
    true
}

/// Indique si le dernier enregistrement est une instruction du mode commande.
#[must_use]
pub fn is_command_session() -> bool {
    COMMAND_ACTIVE.load(Ordering::SeqCst)
}

/// Ferme la session (l'enregistrement s'est arrêté ou a été annulé).
#[must_use]
pub fn take() -> Option<Session> {
    session_slot().take()
}

fn prewarm(app: &AppHandle) {
    if let Some(manager) = llm::manager(app) {
        manager.prewarm();
    }
}

/// Ce que le pipeline lit dans le stockage de Voice pour une dictée.
#[derive(Clone, Debug)]
pub struct TextContext {
    pub snippets: Vec<Snippet>,
    pub dictionary: Vec<DictionaryEntry>,
    pub families: Vec<StyleFamily>,
    pub level: StyleCleanupLevel,
}

impl Default for TextContext {
    fn default() -> Self {
        Self {
            snippets: Vec::new(),
            dictionary: Vec::new(),
            families: style::default_families(),
            level: StyleCleanupLevel::default(),
        }
    }
}

impl TextContext {
    /// Lit le stockage ; un stockage absent ou en échec donne les valeurs par défaut, pour que
    /// la dictée parte quand même.
    #[must_use]
    pub fn load(app: &AppHandle) -> Self {
        let Some(store) = app.try_state::<Arc<VoiceStore>>() else {
            return Self::default();
        };
        let mut context = Self::default();
        match store.snippets() {
            Ok(list) => context.snippets = list,
            Err(error) => tracing::warn!(%error, "extraits illisibles"),
        }
        match store.dictionary() {
            Ok(list) => context.dictionary = list,
            Err(error) => tracing::warn!(%error, "dictionnaire illisible"),
        }
        match store.style() {
            Ok(config) => {
                context.families = config.families;
                context.level = config.cleanup_level;
            }
            Err(error) => tracing::warn!(%error, "styles illisibles"),
        }
        context
    }

    /// Snippets, puis corrections du dictionnaire : tout ce qui précède le LLM.
    #[must_use]
    pub fn prepare(&self, transcript: &str) -> String {
        let expanded = snippets::apply_snippets(transcript, &self.snippets);
        dictionary::apply_dictionary_replacements(&expanded, &self.dictionary)
    }

    /// Ce que le LLM nettoie : les déclencheurs de snippets transformés en marqueurs (restitués
    /// mot pour mot ensuite), puis les corrections du dictionnaire.
    #[must_use]
    pub fn protect(&self, transcript: &str) -> Protected {
        let mut protected = snippets::protect_snippets(transcript, &self.snippets);
        protected.text =
            dictionary::apply_dictionary_replacements(&protected.text, &self.dictionary);
        protected
    }

    /// Le ton de l'app `exe`.
    #[must_use]
    pub fn tone(&self, exe: Option<&str>) -> StyleTone {
        style::resolve_style(exe, &self.families).1
    }

    /// Les mots du dictionnaire donnés au LLM.
    #[must_use]
    pub fn terms(&self) -> Vec<String> {
        dictionary::dictionary_prompt_terms(&self.dictionary)
    }
}

/// Une dictée prête à coller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dictation {
    /// Le texte à coller (peut être vide quand seule la touche Entrée est pressée).
    pub final_text: String,
    /// Le nettoyage par le LLM a été demandé (niveau autre que `none`, modèle présent).
    pub cleanup_requested: bool,
    /// Le nettoyage a échoué ou a été trop lent : `final_text` n'est pas nettoyé.
    pub cleanup_failed: bool,
    /// La dictée s'est terminée par « appuie sur Entrée ».
    pub press_enter: bool,
}

/// Applique snippets, dictionnaire et nettoyage à `transcript`. `on_cleanup` s'exécute
/// juste avant la requête au LLM, pour afficher « Mise en forme… ».
pub async fn finish_dictation(
    app: &AppHandle,
    transcript: &str,
    app_exe: Option<&str>,
    press_enter_enabled: bool,
    on_cleanup: impl FnOnce(),
) -> Dictation {
    let context = TextContext::load(app);
    let prepared = context.prepare(transcript);
    let manager = llm::manager(app).filter(LlmManager::is_available);
    let mut dictation = Dictation {
        final_text: prepared.clone(),
        cleanup_requested: false,
        cleanup_failed: false,
        press_enter: false,
    };
    let protected = context.protect(transcript);
    if protected.only_snippets() {
        // « ma signature » seul : l'extrait part tel quel, sans LLM.
        tracing::debug!("dictée faite d'extraits seulement : pas de mise en forme");
    } else if context.level != StyleCleanupLevel::None && !prepared.trim().is_empty() {
        if let Some(manager) = manager {
            dictation.cleanup_requested = true;
            on_cleanup();
            let tone = context.tone(app_exe);
            let started = Instant::now();
            let result = cleanup(
                &manager,
                &protected.text,
                context.level,
                tone,
                &context.terms(),
            )
            .await
            .and_then(|cleaned| protected.restore(&cleaned).ok_or(LlmError::Implausible));
            match result {
                Ok(cleaned) => {
                    tracing::debug!(
                        elapsed_ms = elapsed_ms(started),
                        chars_in = prepared.chars().count(),
                        chars_out = cleaned.chars().count(),
                        snippets = protected.has_snippets(),
                        "mise en forme faite"
                    );
                    dictation.final_text = cleaned;
                }
                Err(error) => {
                    tracing::warn!(%error, elapsed_ms = elapsed_ms(started), "mise en forme abandonnée, texte brut collé");
                    dictation.cleanup_failed = true;
                }
            }
        } else {
            tracing::debug!("modèle de mise en forme absent : texte sans mise en forme");
        }
    }
    if press_enter_enabled {
        let (text, enter) = strip_press_enter(&dictation.final_text);
        dictation.final_text = text;
        dictation.press_enter = enter;
    }
    dictation
}

async fn cleanup(
    manager: &LlmManager,
    text: &str,
    level: StyleCleanupLevel,
    tone: StyleTone,
    terms: &[String],
) -> Result<String, LlmError> {
    let messages = prompt::cleanup_messages(text, level, tone, terms).ok_or(LlmError::Empty)?;
    let raw = manager
        .chat(&messages, prompt::cleanup_max_tokens(text), CLEANUP_TIMEOUT)
        .await?;
    let cleaned = output::sanitize(&raw);
    if cleaned.trim().is_empty() {
        return Err(LlmError::Empty);
    }
    if !output::is_plausible_cleanup(text, &cleaned) {
        return Err(LlmError::Implausible);
    }
    Ok(output::finish_tone(&cleaned, tone))
}

/// Exécute une instruction du mode commande. `Err` porte le message français pour
/// la barre ; rien ne doit alors être collé.
pub async fn run_command(
    app: &AppHandle,
    transcript: &str,
    session: Option<Session>,
) -> Result<String, &'static str> {
    let context = TextContext::load(app);
    let instruction = dictionary::apply_dictionary_replacements(transcript, &context.dictionary);
    if instruction.trim().is_empty() {
        return Err(bar::MESSAGE_COMMAND_EMPTY);
    }
    let Some(manager) = llm::manager(app).filter(LlmManager::is_available) else {
        return Err(bar::MESSAGE_COMMAND_UNAVAILABLE);
    };
    let pending = session.and_then(|s| s.selection);
    let selection = match pending {
        Some(pending) => tauri::async_runtime::spawn_blocking(move || pending.wait(SELECTION_WAIT))
            .await
            .unwrap_or(Selection::Empty),
        None => Selection::Empty,
    };
    let selected = selection.text();
    if selected.is_none() && aims_at_a_text(&instruction) {
        tracing::debug!("mode commande : consigne sur un texte, sans sélection");
        return Err(bar::MESSAGE_COMMAND_NO_SELECTION);
    }
    let messages = prompt::command_messages(&instruction, selected, &context.terms());
    let started = Instant::now();
    let answer = manager
        .chat(
            &messages,
            prompt::command_max_tokens(selected),
            COMMAND_TIMEOUT,
        )
        .await
        .map_err(|error| {
            tracing::warn!(%error, elapsed_ms = elapsed_ms(started), "mode commande sans réponse");
            bar::MESSAGE_COMMAND_FAILED
        })?;
    let answer = output::guard_command(&output::sanitize_command(&answer), &instruction, selected);
    if answer.trim().is_empty() {
        tracing::warn!("mode commande : réponse vide");
        return Err(bar::MESSAGE_COMMAND_FAILED);
    }
    tracing::debug!(
        elapsed_ms = elapsed_ms(started),
        with_selection = selected.is_some(),
        chars_out = answer.chars().count(),
        "mode commande fait"
    );
    Ok(keep_selection_edges(selected, &answer))
}

/// Indique si une instruction du mode commande porte sur un texte que l'utilisateur désigne
/// (« passe ce texte en vouvoiement », « mets ça sous forme de liste »)
/// plutôt que de demander un nouveau texte (« écris un mail à Paul »). Sans
/// sélection, le modèle inventerait le texte à transformer.
#[must_use]
pub fn aims_at_a_text(instruction: &str) -> bool {
    const POINTED: [&str; 14] = [
        "ce texte",
        "ces textes",
        "cette phrase",
        "ces phrases",
        "ce paragraphe",
        "ce passage",
        "ce message",
        "ce mail",
        "cet e-mail",
        "cet email",
        "cette liste",
        "la sélection",
        "ma sélection",
        "texte sélectionné",
    ];
    let lower = instruction.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '\'' || c == '’'))
        .filter(|w| !w.is_empty())
        .collect();
    let joined = words.join(" ");
    let pointed = POINTED.iter().any(|p| {
        joined == *p
            || joined.starts_with(&format!("{p} "))
            || joined.ends_with(&format!(" {p}"))
            || joined.contains(&format!(" {p} "))
    });
    // « Transforme ça en prompt », « traduis-le », « résume cela ».
    let verb_then_pronoun = matches!(words.get(1), Some(&("ça" | "ca" | "cela" | "ceci")))
        || words
            .first()
            .is_some_and(|w| ["-le", "-la", "-les"].iter().any(|end| w.ends_with(end)));
    pointed || verb_then_pronoun
}

/// La réponse avec les espaces de début et de fin propres à la sélection : un
/// paragraphe sélectionné avec son saut de ligne garde son saut de ligne.
#[must_use]
pub fn keep_selection_edges(selection: Option<&str>, answer: &str) -> String {
    let Some(selection) = selection.filter(|s| !s.trim().is_empty()) else {
        return answer.to_owned();
    };
    let body = selection.trim();
    let start = selection.find(body).unwrap_or(0);
    let lead = selection.get(..start).unwrap_or_default();
    let trail = selection.get(start + body.len()..).unwrap_or_default();
    format!("{lead}{}{trail}", answer.trim())
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Retire un « appuie sur Entrée » final (toute casse, avec ou sans accents
/// ni ponctuation finale) et indique s'il était là.
#[must_use]
pub fn strip_press_enter(text: &str) -> (String, bool) {
    let is_end_mark = |c: char| c.is_whitespace() || matches!(c, '.' | '!' | '…');
    let body = text.trim_end_matches(is_end_mark);
    let chars: Vec<(usize, char)> = body.char_indices().collect();
    for phrase in PRESS_ENTER_PHRASES {
        let len = phrase.chars().count();
        let Some(start) = chars.len().checked_sub(len) else {
            continue;
        };
        let Some(tail) = chars.get(start..) else {
            continue;
        };
        if !tail.iter().map(|&(_, c)| fold_char(c)).eq(phrase.chars()) {
            continue;
        }
        let at_word_start = start
            .checked_sub(1)
            .and_then(|i| chars.get(i))
            .is_none_or(|&(_, c)| !is_word_char(c));
        if !at_word_start {
            continue;
        }
        let cut = tail.first().map_or(0, |&(i, _)| i);
        let kept = body
            .get(..cut)
            .unwrap_or_default()
            .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':'));
        return (kept.to_owned(), true);
    }
    (text.to_owned(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instruction_about_a_text_needs_a_selection() {
        for instruction in [
            "Passe ce texte en vouvoiement.",
            "Transforme ça en prompt.",
            "Mets ça sous forme de liste.",
            "Traduis-le en anglais.",
            "Résume cela.",
            "Corrige les fautes de cette phrase.",
            "Reformule ce mail plus poliment.",
        ] {
            assert!(aims_at_a_text(instruction), "{instruction}");
        }
        for instruction in [
            "Écris-moi un mail à Paul pour lui dire que ça avance.",
            "Fais une liste de courses pour un pique-nique.",
            "Rédige un texte de présentation pour mon site.",
            "Donne-moi trois idées d'articles de blog.",
        ] {
            assert!(!aims_at_a_text(instruction), "{instruction}");
        }
    }

    fn snippet(trigger: &str, expansion: &str) -> Snippet {
        Snippet {
            id: 1,
            trigger: trigger.into(),
            expansion: expansion.into(),
            created_at: 0,
        }
    }

    fn word(word: &str, heard: Option<&str>) -> DictionaryEntry {
        DictionaryEntry {
            id: 1,
            word: word.into(),
            replacement_of: heard.map(Into::into),
            starred: false,
            auto_learned: false,
            created_at: 0,
        }
    }

    #[test]
    fn press_enter_is_stripped_at_the_end_only() {
        assert_eq!(
            strip_press_enter("Merci pour ton retour. Appuie sur Entrée."),
            ("Merci pour ton retour.".to_owned(), true)
        );
        assert_eq!(
            strip_press_enter("c'est envoyé, appuie sur entree"),
            ("c'est envoyé".to_owned(), true)
        );
        assert_eq!(
            strip_press_enter("APPUYEZ SUR ENTRÉE !"),
            (String::new(), true)
        );
        assert_eq!(
            strip_press_enter("Appuie sur entrée pour valider le formulaire."),
            (
                "Appuie sur entrée pour valider le formulaire.".to_owned(),
                false
            )
        );
        assert_eq!(
            strip_press_enter("Il faut réappuie sur entrée"),
            ("Il faut réappuie sur entrée".to_owned(), false)
        );
        assert_eq!(strip_press_enter(""), (String::new(), false));
    }

    #[test]
    fn snippets_run_before_the_dictionary() {
        let context = TextContext {
            snippets: vec![snippet("ma signature", "Camille, Voice")],
            dictionary: vec![word("Voice", Some("voisse"))],
            ..TextContext::default()
        };
        // L'expansion n'est plus jamais recherchée par les snippets, mais le
        // dictionnaire corrige le reste de la dictée.
        assert_eq!(
            context.prepare("merci voisse, ma signature"),
            "merci Voice, Camille, Voice"
        );
    }

    #[test]
    fn the_llm_sees_markers_and_the_dictionary_never_touches_an_expansion() {
        let context = TextContext {
            snippets: vec![snippet("ma signature", "voisse, Rodez")],
            dictionary: vec![word("Voice", Some("voisse"))],
            ..TextContext::default()
        };
        let protected = context.protect("merci voisse ma signature");
        assert_eq!(protected.text, "merci Voice ⟦1⟧");
        assert_eq!(
            protected.restore("Merci Voice, ⟦1⟧").as_deref(),
            Some("Merci Voice, voisse, Rodez")
        );
    }

    #[test]
    fn the_tone_follows_the_app_family() {
        let context = TextContext::default();
        assert_eq!(context.tone(Some("outlook")), StyleTone::Formal);
        assert_eq!(context.tone(Some("slack")), StyleTone::Casual);
        assert_eq!(context.tone(Some("inconnu")), StyleTone::Neutral);
        assert_eq!(context.tone(None), StyleTone::Neutral);
    }

    #[test]
    fn dictionary_words_reach_the_prompt() {
        let context = TextContext {
            dictionary: vec![word("Kalidoc", None), word("Voice", Some("voisse"))],
            ..TextContext::default()
        };
        assert_eq!(context.terms(), ["Kalidoc", "Voice"]);
    }

    #[test]
    fn a_command_keeps_the_line_breaks_around_the_selection() {
        assert_eq!(
            keep_selection_edges(Some("Bonjour Claire.\r\n\r\n"), "Bonjour Madame.\n"),
            "Bonjour Madame.\r\n\r\n"
        );
        assert_eq!(keep_selection_edges(Some("  mot "), "terme"), "  terme ");
        assert_eq!(keep_selection_edges(None, "Texte neuf"), "Texte neuf");
        assert_eq!(
            keep_selection_edges(Some(" \n"), "Texte neuf"),
            "Texte neuf"
        );
    }

    /// Vrai llama-server : les termes du dictionnaire corrigent un mot mal entendu et gardent ses
    /// voisins. `cargo test real_cleanup_uses_dictionary -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs llama-server and the GGUF in .cache"]
    fn real_cleanup_uses_dictionary() {
        let roots = crate::voice::llm::catalog::SearchRoots::for_app(None, None);
        let manager = LlmManager::new(roots, crate::voice::llm::catalog::DEFAULT_LLM_MODEL_ID);
        assert!(manager.is_available(), "llama-server or GGUF missing");
        manager.prewarm();
        let started = Instant::now();
        while manager.status().state != crate::voice::llm::manager::LlmState::Ready {
            assert!(started.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(100));
        }
        let terms = [
            "Kalidoc".to_owned(),
            "Webinox".to_owned(),
            "SEOKey".to_owned(),
        ];
        let cases = [
            (
                "J'ai mis à jour le tableau de Borkalidoc ce matin.",
                "tableau de bord Kalidoc",
            ),
            ("je travaille chez web inox depuis trois ans", "Webinox"),
            (
                "installe l'extension seo key sur le site du client",
                "SEOKey",
            ),
            (
                "on se voit demain pour le devis",
                "on se voit demain pour le devis",
            ),
        ];
        let mut good = 0;
        for (dictated, expected) in cases {
            let result = tauri::async_runtime::block_on(cleanup(
                &manager,
                dictated,
                StyleCleanupLevel::Medium,
                StyleTone::Neutral,
                &terms,
            ));
            println!("{dictated}\n -> {result:?}\n");
            if result.is_ok_and(|r| r.to_lowercase().contains(&expected.to_lowercase())) {
                good += 1;
            }
        }
        manager.shutdown();
        assert_eq!(good, cases.len());
    }

    /// Vrai llama-server : « passe en vouvoiement » sur trois sélections. Lancer
    /// avec `cargo test real_command_switches_to_vous -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs llama-server and the GGUF in .cache"]
    fn real_command_switches_to_vous() {
        let roots = crate::voice::llm::catalog::SearchRoots::for_app(None, None);
        let manager = LlmManager::new(roots, crate::voice::llm::catalog::DEFAULT_LLM_MODEL_ID);
        assert!(manager.is_available(), "llama-server or GGUF missing");
        manager.prewarm();
        let started = Instant::now();
        while manager.status().state != crate::voice::llm::manager::LlmState::Ready {
            assert!(started.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(100));
        }
        let cases = [
            "Bonjour Claire, je te confirme notre rendez-vous de mardi prochain à 10 h pour faire le point sur la refonte du site. Pense à m'envoyer les maquettes de la page d'accueil et la liste des contenus à migrer avant lundi soir. Merci et bonne journée.",
            "Salut Paul, tu as bien reçu mon mail ? Dis-moi si ton client est d'accord.",
            "Je te rappelle demain pour le devis.",
        ];
        let mut good = 0;
        for selection in cases {
            let messages =
                prompt::command_messages("Passe ce texte en vouvoiement.", Some(selection), &[]);
            let answer = tauri::async_runtime::block_on(manager.chat(
                &messages,
                prompt::command_max_tokens(Some(selection)),
                COMMAND_TIMEOUT,
            ))
            .map(|a| output::sanitize(&a));
            println!(
                "{selection}
 -> {answer:?}
"
            );
            if let Ok(answer) = answer {
                let lower = format!(" {} ", answer.to_lowercase());
                let tu = [
                    " tu ", " te ", " t'", " ton ", " ta ", " tes ", " pense ", " nous ",
                ];
                if lower.contains("vous") && !tu.iter().any(|w| lower.contains(w)) {
                    good += 1;
                }
            }
        }
        manager.shutdown();
        assert_eq!(good, cases.len());
    }

    /// Vrai llama-server : commandes de mise en forme sur une sélection (« transforme ça
    /// en prompt », « mets ça sous forme de liste », titres Markdown). Chaque
    /// réponse garde les faits de la sélection, n'invente aucun des mots listés et
    /// ne porte aucun gras. Lancer avec
    /// `cargo test real_command_formats_the_selection -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs llama-server and the GGUF in .cache"]
    fn real_command_formats_the_selection() {
        // (instruction, sélection, faits à garder, mots qu'une réponse fidèle n'a jamais)
        let cases: [(&str, &str, &[&str], &[&str]); 8] = [
            (
                "Transforme ça en prompt.",
                "Fais-moi une liste de courses pour un pique-nique de dix personnes samedi.",
                &["pique-nique", "dix", "samedi"],
                &["boisson", "dessert", "équilibr", "variét"],
            ),
            (
                "Transforme ça en prompt.",
                "Écris-moi un mail de relance pour un devis.",
                &["relance", "devis"],
                &["professionnel", "clair", "vous", "envoyez"],
            ),
            (
                "Transforme ça en prompt en bon Markdown.",
                "J'aimerais que tu m'écrives un article de blog sur la maintenance WordPress pour les petites entreprises à Rodez, environ 800 mots, avec un ton simple, et à la fin un appel à me contacter pour un devis gratuit.",
                &["800", "rodez", "wordpress", "devis"],
                &["structur", "conclusion", "conseils", "bonnes pratiques"],
            ),
            (
                "Transforme ça en prompt.",
                "Fais-moi une liste des tâches pour refaire le site de la boulangerie Martin à Rodez, avec un budget de 1500 euros, avant fin janvier.",
                &["martin", "rodez", "1500", "janvier"],
                &["horaires", "réservation", "localisation"],
            ),
            (
                "Fais-en un prompt pour ChatGPT.",
                "Bon alors il faudrait que tu regardes les avis Google du restaurant, qu'on voit ce qui revient le plus souvent dans les critiques négatives, et qu'on propose une réponse type pour chacune, en restant poli parce que le patron est un peu soupe au lait.",
                &["google", "négati", "poli"],
                &["propreté", "temps d'attente", "rassurant"],
            ),
            (
                "Transforme ça en prompt.",
                "Mon client Nuvelia veut migrer quinze sites WordPress vers un nouveau serveur ce week-end. Il faut une checklist de migration étape par étape. Les sites utilisent WooCommerce pour trois d'entre eux. Il ne faut aucune coupure le lundi matin.",
                &["nuvelia", "wordpress", "woocommerce", "week-end", "lundi"],
                &["sauvegarde", "dns", "rollback"],
            ),
            (
                "Mets ça sous forme de liste.",
                "Il faut acheter du pain, du lait et des œufs, puis passer à la poste et appeler le plombier.",
                &["- ", "pain", "lait", "œufs", "poste", "plombier"],
                &["#"],
            ),
            (
                "Mets ça en forme en Markdown avec des titres.",
                "Réunion du 3 décembre. Présents : Marc, Julie et moi. Points abordés : le nouveau site, le budget de l'année prochaine. Décisions : on lance le site en mars, Julie s'occupe des photos. Prochaine réunion le 10 décembre.",
                &["# ", "marc", "julie", "mars", "10 décembre"],
                &[],
            ),
        ];
        let roots = crate::voice::llm::catalog::SearchRoots::for_app(None, None);
        let manager = LlmManager::new(roots, crate::voice::llm::catalog::DEFAULT_LLM_MODEL_ID);
        assert!(manager.is_available(), "llama-server or GGUF missing");
        manager.prewarm();
        let started = Instant::now();
        while manager.status().state != crate::voice::llm::manager::LlmState::Ready {
            assert!(started.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut failures = Vec::new();
        for (instruction, selection, facts, invented) in cases {
            let messages = prompt::command_messages(instruction, Some(selection), &[]);
            let answer = tauri::async_runtime::block_on(manager.chat(
                &messages,
                prompt::command_max_tokens(Some(selection)),
                COMMAND_TIMEOUT,
            ))
            .map_or_else(
                |_| String::new(),
                |a| {
                    output::guard_command(
                        &output::sanitize_command(&a),
                        instruction,
                        Some(selection),
                    )
                },
            );
            println!("{instruction} | {selection}\n{answer}\n");
            let lower = answer.to_lowercase();
            let missing: Vec<_> = facts.iter().filter(|f| !lower.contains(*f)).collect();
            let added: Vec<_> = invented.iter().filter(|w| lower.contains(*w)).collect();
            if !missing.is_empty() || !added.is_empty() || answer.contains("**") {
                failures.push(format!(
                    "{selection} : manque {missing:?}, inventé {added:?}"
                ));
            }
        }
        manager.shutdown();
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// Vrai llama-server (cache de dev, Vulkan) : démarrage à froid, puis le nettoyage
    /// d'une dictée d'environ 15 s, trois fois. Lancer avec
    /// `cargo test real_cleanup_latency -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs llama-server and the GGUF in .cache"]
    fn real_cleanup_latency() {
        let roots = crate::voice::llm::catalog::SearchRoots::for_app(None, None);
        let manager = LlmManager::new(roots, crate::voice::llm::catalog::DEFAULT_LLM_MODEL_ID);
        assert!(manager.is_available(), "llama-server or GGUF missing");
        let text = "euh bonjour Marc alors je voulais te dire que la réunion de lundi non plutôt                     mardi est décalée à dix heures euh et du coup est-ce que tu peux prévenir                     l'équipe et préparer le compte rendu du dernier sprint avant jeudi merci beaucoup";
        let started = Instant::now();
        manager.prewarm();
        while manager.status().state != crate::voice::llm::manager::LlmState::Ready {
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "{:?}",
                manager.status()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("serveur prêt en {} ms", started.elapsed().as_millis());
        let terms = vec!["Voice".to_owned()];
        for run in 0..4 {
            let t = Instant::now();
            let result = tauri::async_runtime::block_on(cleanup(
                &manager,
                text,
                StyleCleanupLevel::Medium,
                StyleTone::Neutral,
                &terms,
            ));
            let label = if run == 0 { "premier" } else { "suivant" };
            println!(
                "essai {run} ({label}) : {} ms (depuis le lancement {} ms) -> {result:?}",
                t.elapsed().as_millis(),
                started.elapsed().as_millis()
            );
            assert!(result.is_ok());
        }
        manager.shutdown();
    }

    /// Vrai llama-server : le modèle par défaut recopie les marqueurs de snippets, si bien que
    /// les textes enregistrés reviennent mot pour mot. Lancer avec
    /// `cargo test real_cleanup_keeps_snippets -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs llama-server and the GGUF in .cache"]
    fn real_cleanup_keeps_snippets() {
        let roots = crate::voice::llm::catalog::SearchRoots::for_app(None, None);
        let manager = LlmManager::new(roots, crate::voice::llm::catalog::DEFAULT_LLM_MODEL_ID);
        assert!(manager.is_available(), "llama-server or GGUF missing");
        manager.prewarm();
        let started = Instant::now();
        while manager.status().state != crate::voice::llm::manager::LlmState::Ready {
            assert!(started.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(100));
        }
        let context = TextContext {
            snippets: vec![
                snippet("ma signature", "Bien à toi,\nCamille Martin\nWebinox"),
                snippet("mon adresse mail", "contact@exemple.fr"),
                snippet("lien agenda", "https://exemple.fr/agenda"),
            ],
            ..TextContext::default()
        };
        let dictations = [
            "euh salut Marc merci pour ton retour je te rappelle demain ma signature",
            "tu peux m'écrire à mon adresse mail quand tu veux",
            "pour réserver un créneau euh passe par le lien agenda et dis-moi virgule merci",
            "bonjour Claire alors le devis non plutôt la facture part ce soir ma signature",
        ];
        let mut kept = 0;
        for text in dictations {
            let protected = context.protect(text);
            let result = tauri::async_runtime::block_on(cleanup(
                &manager,
                &protected.text,
                StyleCleanupLevel::Medium,
                StyleTone::Neutral,
                &[],
            ));
            let restored = result.as_ref().ok().and_then(|c| protected.restore(c));
            println!("{:?}\n -> {result:?}\n -> {restored:?}\n", protected.text);
            if restored.is_some() {
                kept += 1;
            }
        }
        manager.shutdown();
        assert_eq!(kept, dictations.len());
    }

    #[test]
    fn the_session_flag_is_consumed_once() {
        set_next_command(true);
        assert!(NEXT_COMMAND.swap(false, Ordering::SeqCst));
        assert!(!NEXT_COMMAND.load(Ordering::SeqCst));
    }
}
