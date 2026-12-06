//! Commandes de données de Voice (jalon 3) : dictionnaire, snippets, styles, notes,
//! historique, statistiques et effacement des données. Les erreurs arrivent à l'interface sous forme de messages en français.
//!
//! Chaque commande est `async` pour que Tauri l'exécute hors du thread principal.
#![warn(clippy::pedantic)]
// Tauri passe leurs arguments aux commandes par valeur.
#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use tauri::State;

use crate::managers::history::HistoryManager;
use crate::voice::store::dictations::HistoryItem;
use crate::voice::store::dictionary::{self, DictionaryEntry};
use crate::voice::store::notes::{self, Note};
use crate::voice::store::snippets::{self, Snippet};
use crate::voice::store::stats::VoiceStats;
use crate::voice::store::style::{self, AppFamily, StyleCleanupLevel, StyleConfig, StyleTone};
use crate::voice::store::{EraseCategory, ImportReport, StoreError, VoiceStore};

type Store<'a> = State<'a, Arc<VoiceStore>>;
type History<'a> = State<'a, Arc<HistoryManager>>;

fn message(error: &StoreError) -> String {
    tracing::warn!(target: "voice::store", erreur = %error, "commande de données en échec");
    error.to_string()
}

fn read_file(path: &str) -> Result<String, StoreError> {
    Ok(std::fs::read_to_string(path)?)
}

fn write_file(path: &str, content: &str) -> Result<(), StoreError> {
    Ok(std::fs::write(path, content)?)
}

// ---- Dictionnaire ----

/// Toutes les entrées du dictionnaire, la plus ancienne en premier (l'interface trie).
#[tauri::command]
#[specta::specta]
pub async fn dictionary_list(store: Store<'_>) -> Result<Vec<DictionaryEntry>, String> {
    store.dictionary().map_err(|e| message(&e))
}

/// Ajoute un mot ou, avec `replacement_of`, une correction forme entendue → mot.
#[tauri::command]
#[specta::specta]
pub async fn dictionary_add(
    store: Store<'_>,
    word: String,
    replacement_of: Option<String>,
) -> Result<DictionaryEntry, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    dictionary::add(&conn, &word, replacement_of.as_deref(), false).map_err(|e| message(&e))
}

/// « Ajouter » sur une notification `dictionary-suggestion` : ajoute la
/// correction comme apprise par Voice (`autoLearned`).
#[tauri::command]
#[specta::specta]
pub async fn dictionary_accept_suggestion(
    store: Store<'_>,
    word: String,
    replacement_of: String,
) -> Result<DictionaryEntry, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    dictionary::add(&conn, &word, Some(&replacement_of), true).map_err(|e| message(&e))
}

/// « Apprendre de tes corrections » : surveille le champ après chaque collage et
/// propose les mots corrigés pour le dictionnaire.
#[tauri::command]
#[specta::specta]
pub fn change_learn_from_corrections_setting(app: tauri::AppHandle, enabled: bool) {
    let mut settings = crate::settings::get_settings(&app);
    settings.learn_from_corrections = enabled;
    crate::settings::write_settings(&app, settings);
}

#[tauri::command]
#[specta::specta]
pub async fn dictionary_update(
    store: Store<'_>,
    id: i64,
    word: String,
    replacement_of: Option<String>,
) -> Result<DictionaryEntry, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    dictionary::update(&conn, id, &word, replacement_of.as_deref()).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn dictionary_set_starred(
    store: Store<'_>,
    id: i64,
    starred: bool,
) -> Result<DictionaryEntry, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    dictionary::set_starred(&conn, id, starred).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn dictionary_delete(store: Store<'_>, ids: Vec<i64>) -> Result<(), String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    dictionary::delete(&conn, &ids)
        .map(|_| ())
        .map_err(|e| message(&e))
}

/// Importe un fichier CSV `mot;forme entendue`.
#[tauri::command]
#[specta::specta]
pub async fn dictionary_import_csv(store: Store<'_>, path: String) -> Result<ImportReport, String> {
    let content = read_file(&path).map_err(|e| message(&e))?;
    let conn = store.conn().map_err(|e| message(&e))?;
    let report = dictionary::import_csv(&conn, &content).map_err(|e| message(&e))?;
    tracing::info!(target: "voice::store", ajoutes = report.added, ignores = report.skipped, "dictionnaire importé");
    Ok(report)
}

#[tauri::command]
#[specta::specta]
pub async fn dictionary_export_csv(store: Store<'_>, path: String) -> Result<(), String> {
    let content = {
        let conn = store.conn().map_err(|e| message(&e))?;
        dictionary::export_csv(&conn).map_err(|e| message(&e))?
    };
    write_file(&path, &content).map_err(|e| message(&e))
}

// ---- Snippets ----

/// Tous les snippets, le plus ancien en premier.
#[tauri::command]
#[specta::specta]
pub async fn snippet_list(store: Store<'_>) -> Result<Vec<Snippet>, String> {
    store.snippets().map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn snippet_add(
    store: Store<'_>,
    trigger: String,
    expansion: String,
) -> Result<Snippet, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    snippets::add(&conn, &trigger, &expansion).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn snippet_update(
    store: Store<'_>,
    id: i64,
    trigger: String,
    expansion: String,
) -> Result<Snippet, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    snippets::update(&conn, id, &trigger, &expansion).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn snippet_delete(store: Store<'_>, ids: Vec<i64>) -> Result<(), String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    snippets::delete(&conn, &ids)
        .map(|_| ())
        .map_err(|e| message(&e))
}

/// Importe un fichier CSV `declencheur;texte`.
#[tauri::command]
#[specta::specta]
pub async fn snippet_import_csv(store: Store<'_>, path: String) -> Result<ImportReport, String> {
    let content = read_file(&path).map_err(|e| message(&e))?;
    let conn = store.conn().map_err(|e| message(&e))?;
    let report = snippets::import_csv(&conn, &content).map_err(|e| message(&e))?;
    tracing::info!(target: "voice::store", ajoutes = report.added, modifies = report.updated, ignores = report.skipped, "extraits importés");
    Ok(report)
}

#[tauri::command]
#[specta::specta]
pub async fn snippet_export_csv(store: Store<'_>, path: String) -> Result<(), String> {
    let content = {
        let conn = store.conn().map_err(|e| message(&e))?;
        snippets::export_csv(&conn).map_err(|e| message(&e))?
    };
    write_file(&path, &content).map_err(|e| message(&e))
}

// ---- Style ----

/// Toutes les familles (ton et apps) et le niveau de nettoyage.
#[tauri::command]
#[specta::specta]
pub async fn style_get(store: Store<'_>) -> Result<StyleConfig, String> {
    store.style().map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn style_set_family_tone(
    store: Store<'_>,
    family: AppFamily,
    tone: StyleTone,
) -> Result<(), String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    style::set_family_tone(&conn, family, tone).map_err(|e| message(&e))
}

/// Remplace les apps (noms d'exécutables) de `family` ; une app listée ici
/// quitte sa famille précédente.
#[tauri::command]
#[specta::specta]
pub async fn style_set_family_apps(
    store: Store<'_>,
    family: AppFamily,
    exes: Vec<String>,
) -> Result<(), String> {
    let mut conn = store.conn().map_err(|e| message(&e))?;
    style::set_family_apps(&mut conn, family, &exes).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn style_set_cleanup_level(
    store: Store<'_>,
    level: StyleCleanupLevel,
) -> Result<(), String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    style::set_cleanup_level(&conn, level).map_err(|e| message(&e))
}

// ---- Notes ----

/// Les notes qui correspondent à `query` (toutes les notes sans requête), la plus récente en premier.
#[tauri::command]
#[specta::specta]
pub async fn note_list(store: Store<'_>, query: Option<String>) -> Result<Vec<Note>, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    notes::list(&conn, query.as_deref()).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn note_get(store: Store<'_>, id: i64) -> Result<Note, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    notes::get(&conn, id).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn note_create(store: Store<'_>) -> Result<Note, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    notes::create(&conn).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn note_save(store: Store<'_>, id: i64, body: String) -> Result<Note, String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    notes::save(&conn, id, &body).map_err(|e| message(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn note_delete(store: Store<'_>, id: i64) -> Result<(), String> {
    let conn = store.conn().map_err(|e| message(&e))?;
    notes::delete(&conn, id).map_err(|e| message(&e))
}

// ---- Historique et statistiques ----

fn history_error(error: &anyhow::Error) -> String {
    tracing::warn!(target: "voice::store", erreur = %error, "commande d'historique en échec");
    error.to_string()
}

/// Les dictées des 30 derniers jours, la plus récente en premier, `limit` (200 au plus) à
/// partir de `offset`, filtrées par `query` (casse et accents ignorés).
#[tauri::command]
#[specta::specta]
pub async fn history_list(
    history: History<'_>,
    query: Option<String>,
    offset: u32,
    limit: u32,
) -> Result<Vec<HistoryItem>, String> {
    history
        .list_items(query.as_deref(), offset, limit)
        .map_err(|e| history_error(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn history_delete(history: History<'_>, id: i64) -> Result<(), String> {
    history
        .delete_entry(id)
        .await
        .map_err(|e| history_error(&e))
}

/// Supprime toutes les dictées ; les statistiques restent.
#[tauri::command]
#[specta::specta]
pub async fn history_clear(history: History<'_>) -> Result<(), String> {
    history.clear_all().map_err(|e| history_error(&e))
}

/// La transcription brute (avant nettoyage) d'une dictée.
#[tauri::command]
#[specta::specta]
pub async fn history_raw(history: History<'_>, id: i64) -> Result<String, String> {
    history.raw_text(id).map_err(|e| history_error(&e))
}

#[tauri::command]
#[specta::specta]
pub async fn stats_get(history: History<'_>) -> Result<VoiceStats, String> {
    history.stats().map_err(|e| history_error(&e))
}

// ---- Effacement des données ----

/// Efface les catégories choisies. `dictations` remet aussi les statistiques à zéro.
#[tauri::command]
#[specta::specta]
pub async fn erase_data(
    store: Store<'_>,
    history: History<'_>,
    categories: Vec<EraseCategory>,
) -> Result<(), String> {
    if categories.contains(&EraseCategory::Dictations) {
        history.erase_dictations().map_err(|e| history_error(&e))?;
    }
    store.erase(&categories).map_err(|e| message(&e))
}
