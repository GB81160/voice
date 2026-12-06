//! La vue de Voice sur le `history.db` hérité : la liste des dictées affichée dans
//! l'interface, la rétention de 30 jours, l'app et la durée de chaque dictée et
//! les statistiques cumulées. `HistoryManager` appelle ces fonctions, si bien que
//! le gestionnaire hérité ne gagne que de minces enveloppes.
//!
//! Les changements de schéma ici ne sont pas des migrations versionnées : comme les
//! `ADDED_COLUMNS` hérités, les colonnes nullables et tables en plus gardent `user_version`
//! inchangé pour que le schéma amont l'ouvre encore.

use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::matching::{count_words, fold_char};
use super::stats::{self, VoiceStats};

/// Les dictées plus anciennes que ceci sont effacées.
pub const RETENTION_DAYS: i64 = 30;

/// Nombre maximal d'entrées renvoyées par une page de [`list`].
pub const MAX_PAGE: u32 = 200;

/// Colonnes que Voice ajoute à `transcription_history`, avec leur type.
const VOICE_COLUMNS: &[(&str, &str)] = &[("app_name", "TEXT"), ("duration_ms", "INTEGER")];

/// Une dictée telle que l'interface l'affiche.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: i64,
    /// Texte final : la version nettoyée quand il y en a une, sinon la brute.
    pub text: String,
    /// La transcription avant tout nettoyage.
    pub raw_text: String,
    /// Exécutable de l'app dans laquelle on a dicté (`outlook`), quand il est connu.
    pub app_name: Option<String>,
    pub words: u32,
    /// Durée de la parole, 0 quand elle est inconnue.
    pub duration_ms: u32,
    /// Heure Unix en millisecondes.
    pub created_at: i64,
}

fn has_column(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('transcription_history') WHERE name = ?1",
        [name],
        |row| row.get(0),
    )
}

/// Ajoute les colonnes de Voice et la table des statistiques quand elles manquent.
pub fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    for (column, kind) in VOICE_COLUMNS {
        if !has_column(conn, column)? {
            conn.execute(
                &format!("ALTER TABLE transcription_history ADD COLUMN {column} {kind}"),
                [],
            )?;
            tracing::info!(target: "voice::store", colonne = column, "colonne ajoutée à l'historique");
        }
    }
    stats::ensure_table(conn)
}

/// L'heure Unix (en secondes) avant laquelle les entrées sont purgées.
#[must_use]
pub fn retention_cutoff(now_s: i64) -> i64 {
    now_s - RETENTION_DAYS * 24 * 60 * 60
}

/// Noms de fichier des entrées qui correspondent à `filter` (enregistrements hérités ; vide
/// pour les dictées de Voice, qui ne gardent que du texte).
fn file_names(
    conn: &Connection,
    filter: &str,
    param: Option<i64>,
) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT file_name FROM transcription_history {filter}"
    ))?;
    let rows = stmt.query_map(rusqlite::params_from_iter(param), |r| r.get::<_, String>(0))?;
    Ok(rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|f| !f.is_empty())
        .collect())
}

/// Supprime chaque entrée datée d'avant `cutoff_s`, enregistrée ou non. Renvoie combien
/// sont parties et les fichiers d'enregistrement qu'elles laissent à supprimer.
pub fn purge_older_than(
    conn: &Connection,
    cutoff_s: i64,
) -> rusqlite::Result<(usize, Vec<String>)> {
    let files = file_names(conn, "WHERE timestamp < ?1", Some(cutoff_s))?;
    let deleted = conn.execute(
        "DELETE FROM transcription_history WHERE timestamp < ?1",
        [cutoff_s],
    )?;
    Ok((deleted, files))
}

/// Supprime toutes les entrées et les statistiques cumulées. Renvoie les fichiers
/// d'enregistrement restant à supprimer.
pub fn erase_all(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let files = file_names(conn, "", None)?;
    conn.execute("DELETE FROM transcription_history", [])?;
    stats::clear(conn)?;
    Ok(files)
}

/// Supprime toutes les entrées ; les statistiques cumulées restent.
pub fn clear(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let files = file_names(conn, "", None)?;
    conn.execute("DELETE FROM transcription_history", [])?;
    Ok(files)
}

/// `text` normalisé pour une recherche insensible à la casse et aux accents.
fn fold(text: &str) -> String {
    text.chars().map(fold_char).collect()
}

fn map_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryItem> {
    let raw_text: String = row.get(1)?;
    let processed: Option<String> = row.get(2)?;
    let text = processed
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| raw_text.clone());
    let duration: Option<i64> = row.get(4)?;
    let created_s: i64 = row.get(5)?;
    Ok(HistoryItem {
        id: row.get(0)?,
        words: count_words(&text),
        text,
        raw_text,
        app_name: row.get(3)?,
        duration_ms: duration
            .and_then(|d| u32::try_from(d).ok())
            .unwrap_or_default(),
        created_at: created_s.saturating_mul(1000),
    })
}

const ITEM_COLUMNS: &str =
    "id, transcription_text, post_processed_text, app_name, duration_ms, timestamp";

/// Les dictées, les plus récentes d'abord, `limit` (au plus [`MAX_PAGE`]) à partir de `offset`.
/// Avec une requête, seulement celles dont le texte final ou brut la contient, casse et
/// accents ignorés. Les fichiers transcrits sont écartés.
pub fn list(
    conn: &Connection,
    query: Option<&str>,
    offset: u32,
    limit: u32,
) -> rusqlite::Result<Vec<HistoryItem>> {
    let limit = limit.min(MAX_PAGE);
    let base = format!(
        "SELECT {ITEM_COLUMNS} FROM transcription_history
         WHERE source_name IS NULL
         ORDER BY timestamp DESC, id DESC"
    );
    let needle = query.map(fold).filter(|q| !q.trim().is_empty());
    let Some(needle) = needle else {
        let mut stmt = conn.prepare(&format!("{base} LIMIT ?1 OFFSET ?2"))?;
        let rows = stmt.query_map(params![limit, offset], map_item)?;
        return rows.collect();
    };
    // L'historique contient 30 jours au plus : filtrer en Rust donne une recherche insensible
    // aux accents et à la casse que le LIKE de SQLite ne permet pas.
    let needle = needle.trim().to_owned();
    let mut stmt = conn.prepare(&base)?;
    let mut items = Vec::new();
    let mut skipped = 0;
    let max = usize::try_from(limit).unwrap_or(usize::MAX);
    for item in stmt.query_map([], map_item)? {
        let item = item?;
        if !fold(&item.text).contains(&needle) && !fold(&item.raw_text).contains(&needle) {
            continue;
        }
        if skipped < offset {
            skipped += 1;
            continue;
        }
        if items.len() >= max {
            break;
        }
        items.push(item);
    }
    Ok(items)
}

/// La transcription brute de l'entrée `id`.
pub fn raw_text(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT transcription_text FROM transcription_history WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .optional()
}

/// Ajoute les mots d'une dictée tout juste enregistrée aux statistiques cumulées.
pub fn count_saved(conn: &Connection, day: NaiveDate, final_text: &str) -> rusqlite::Result<()> {
    stats::add(conn, day, u64::from(count_words(final_text)), 0, 0)
}

/// Enregistre l'app dans laquelle on a dicté et la durée de parole de l'entrée `id`, et
/// ajoute cette durée aux statistiques (une seule fois : un second appel ne met à jour que
/// l'entrée). Renvoie false quand l'entrée n'existe pas.
pub fn record_details(
    conn: &Connection,
    id: i64,
    app_name: Option<&str>,
    duration_ms: u64,
) -> rusqlite::Result<bool> {
    let row = conn
        .query_row(
            "SELECT timestamp, transcription_text, post_processed_text, duration_ms
             FROM transcription_history WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((timestamp, raw, processed, previous)) = row else {
        return Ok(false);
    };
    let duration = i64::try_from(duration_ms).unwrap_or(i64::MAX);
    conn.execute(
        "UPDATE transcription_history SET app_name = ?1, duration_ms = ?2 WHERE id = ?3",
        params![app_name, duration, id],
    )?;
    if previous.unwrap_or(0) == 0 && duration_ms > 0 {
        let text = processed.filter(|p| !p.trim().is_empty()).unwrap_or(raw);
        let words = u64::from(count_words(&text));
        stats::add(conn, stats::local_day(timestamp), 0, duration_ms, words)?;
    }
    Ok(true)
}

/// Les statistiques à la date `today`.
pub fn statistics(conn: &Connection, today: NaiveDate) -> rusqlite::Result<VoiceStats> {
    Ok(stats::compute(&stats::load(conn)?, today))
}

#[cfg(test)]
// `assert!(x.is_empty())` se lit mieux qu'une comparaison avec un tableau vide.
#[allow(clippy::assert_is_empty)]
mod tests {
    use super::*;

    /// La table héritée telle que ses migrations la créent, plus le schéma de Voice.
    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE transcription_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_name TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                saved BOOLEAN NOT NULL DEFAULT 0,
                title TEXT NOT NULL,
                transcription_text TEXT NOT NULL,
                post_processed_text TEXT,
                post_process_prompt TEXT,
                post_process_requested BOOLEAN NOT NULL DEFAULT 0,
                source_name TEXT,
                language TEXT,
                language_source TEXT
            );",
        )
        .unwrap();
        ensure_schema(&conn).unwrap();
        conn
    }

    fn insert(conn: &Connection, timestamp: i64, raw: &str, processed: Option<&str>) -> i64 {
        conn.execute(
            "INSERT INTO transcription_history (file_name, timestamp, saved, title, transcription_text, post_processed_text)
             VALUES ('', ?1, 0, '', ?2, ?3)",
            params![timestamp, raw, processed],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    const DAY: i64 = 24 * 60 * 60;

    #[test]
    fn schema_is_added_once_without_touching_user_version() {
        let conn = conn();
        ensure_schema(&conn).unwrap();
        assert!(has_column(&conn, "app_name").unwrap());
        assert!(has_column(&conn, "duration_ms").unwrap());
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 0);
    }

    #[test]
    fn an_entry_31_days_old_is_purged() {
        let conn = conn();
        let now = 1_800_000_000;
        let old = insert(&conn, now - 31 * DAY, "vieux", None);
        conn.execute(
            "UPDATE transcription_history SET saved = 1 WHERE id = ?1",
            [old],
        )
        .unwrap();
        let recent = insert(&conn, now - 29 * DAY, "récent", None);
        let (deleted, files) = purge_older_than(&conn, retention_cutoff(now)).unwrap();
        assert_eq!(deleted, 1);
        assert!(files.is_empty());
        let ids: Vec<i64> = list(&conn, None, 0, 10)
            .unwrap()
            .iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(ids, vec![recent]);
    }

    #[test]
    fn cutoff_is_thirty_days() {
        assert_eq!(retention_cutoff(30 * DAY + 5), 5);
    }

    #[test]
    fn purge_keeps_the_running_statistics() {
        let conn = conn();
        let now = 1_800_000_000;
        insert(&conn, now - 40 * DAY, "un deux trois", None);
        count_saved(&conn, stats::local_day(now - 40 * DAY), "un deux trois").unwrap();
        purge_older_than(&conn, retention_cutoff(now)).unwrap();
        let today = stats::local_day(now);
        assert_eq!(statistics(&conn, today).unwrap().total_words, 3);
    }

    #[test]
    fn items_use_the_cleaned_text_and_milliseconds() {
        let conn = conn();
        let id = insert(&conn, 1_000, "euh bonjour euh", Some("Bonjour."));
        let blank = insert(&conn, 2_000, "brut seul", Some("  "));
        let items = list(&conn, None, 0, 10).unwrap();
        assert_eq!(items[0].id, blank);
        assert_eq!(items[0].text, "brut seul");
        let item = &items[1];
        assert_eq!(item.id, id);
        assert_eq!(item.text, "Bonjour.");
        assert_eq!(item.raw_text, "euh bonjour euh");
        assert_eq!(item.words, 1);
        assert_eq!(item.created_at, 1_000_000);
        assert_eq!(item.app_name, None);
        assert_eq!(item.duration_ms, 0);
        assert_eq!(
            raw_text(&conn, id).unwrap().as_deref(),
            Some("euh bonjour euh")
        );
        assert_eq!(raw_text(&conn, 999).unwrap(), None);
    }

    #[test]
    fn list_pages_and_skips_files() {
        let conn = conn();
        for t in 1..=5 {
            insert(&conn, t, &format!("dictée {t}"), None);
        }
        conn.execute(
            "INSERT INTO transcription_history (file_name, timestamp, title, transcription_text, source_name)
             VALUES ('f.wav', 99, '', 'fichier', 'f.mp3')",
            [],
        )
        .unwrap();
        let page = |offset, limit| -> Vec<String> {
            list(&conn, None, offset, limit)
                .unwrap()
                .into_iter()
                .map(|i| i.text)
                .collect()
        };
        assert_eq!(page(0, 2), vec!["dictée 5", "dictée 4"]);
        assert_eq!(page(4, 2), vec!["dictée 1"]);
        assert!(page(9, 2).is_empty());
    }

    #[test]
    fn search_ignores_case_and_accents_and_pages() {
        let conn = conn();
        insert(&conn, 1, "Réunion lundi", None);
        insert(&conn, 2, "rien", Some("Rien du tout"));
        insert(&conn, 3, "euh reunion mardi", Some("Réunion mardi."));
        insert(&conn, 4, "REUNION mercredi", None);
        let search = |q: &str, offset, limit| -> Vec<i64> {
            list(&conn, Some(q), offset, limit)
                .unwrap()
                .into_iter()
                .map(|i| i.created_at / 1000)
                .collect()
        };
        assert_eq!(search("réunion", 0, 10), vec![4, 3, 1]);
        assert_eq!(search("REUNION", 1, 1), vec![3]);
        assert_eq!(search("euh", 0, 10), vec![3]); // le texte brut est aussi cherché
        assert_eq!(search("  ", 0, 10).len(), 4);
        assert!(search("absent", 0, 10).is_empty());
    }

    #[test]
    fn details_are_recorded_and_counted_once() {
        let conn = conn();
        let now = 1_800_000_000;
        let id = insert(&conn, now, "un deux", Some("Un, deux, trois."));
        count_saved(&conn, stats::local_day(now), "Un, deux, trois.").unwrap();
        assert!(record_details(&conn, id, Some("outlook"), 1_500).unwrap());
        assert!(record_details(&conn, id, Some("slack"), 9_000).unwrap());
        assert!(!record_details(&conn, 999, None, 10).unwrap());

        let item = &list(&conn, None, 0, 1).unwrap()[0];
        assert_eq!(item.app_name.as_deref(), Some("slack"));
        assert_eq!(item.duration_ms, 9_000);
        let days = stats::load(&conn).unwrap();
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].words, 3);
        assert_eq!(days[0].duration_ms, 1_500);
        assert_eq!(days[0].timed_words, 3);
    }

    #[test]
    fn clear_keeps_statistics_and_erase_all_drops_them() {
        let conn = conn();
        insert(&conn, 1, "a", None);
        count_saved(&conn, stats::local_day(1), "a b").unwrap();
        clear(&conn).unwrap();
        assert!(list(&conn, None, 0, 10).unwrap().is_empty());
        assert_eq!(stats::load(&conn).unwrap().len(), 1);
        insert(&conn, 2, "b", None);
        erase_all(&conn).unwrap();
        assert!(list(&conn, None, 0, 10).unwrap().is_empty());
        assert!(stats::load(&conn).unwrap().is_empty());
    }
}
