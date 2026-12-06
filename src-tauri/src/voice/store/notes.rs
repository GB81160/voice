//! Notes Markdown avec recherche plein texte (`SQLite` FTS5, compilé grâce à la
//! feature `bundled` de rusqlite : libsqlite3-sys passe `SQLITE_ENABLE_FTS5`).

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::{now_ms, StoreError};

/// Titre le plus long tiré d'une note, en caractères.
const MAX_TITLE_CHARS: usize = 80;

/// Une note. `title` est tiré de la première ligne non vide de `body`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: i64,
    pub title: String,
    pub body: String,
    /// Heure Unix en millisecondes.
    pub updated_at: i64,
}

/// Le titre d'une note : sa première ligne non vide, sans marques de titre
/// Markdown, coupée à 80 caractères ; « Sans titre » pour une note vide.
#[must_use]
pub fn derive_title(body: &str) -> String {
    let line = body
        .lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty());
    match line {
        None => "Sans titre".to_owned(),
        Some(line) if line.chars().count() > MAX_TITLE_CHARS => {
            let cut: String = line.chars().take(MAX_TITLE_CHARS - 1).collect();
            format!("{}…", cut.trim_end())
        }
        Some(line) => line.to_owned(),
    }
}

/// Une requête FTS5 pour ce que l'utilisateur a tapé : chaque mot doit apparaître, comme
/// préfixe de mot. Les mots sont mis entre guillemets, si bien que les opérateurs FTS5 tapés par l'utilisateur restent du simple
/// texte. `None` quand il n'y a aucun mot à chercher.
#[must_use]
pub fn fts_query(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    let body: String = row.get(1)?;
    Ok(Note {
        id: row.get(0)?,
        title: derive_title(&body),
        body,
        updated_at: row.get(2)?,
    })
}

/// Les notes qui correspondent à `query` (toutes les notes sans requête), les plus récemment modifiées d'abord.
pub fn list(conn: &Connection, query: Option<&str>) -> Result<Vec<Note>, StoreError> {
    let Some(fts) = query.and_then(fts_query) else {
        let mut stmt = conn
            .prepare("SELECT id, body, updated_at FROM note ORDER BY updated_at DESC, id DESC")?;
        let rows = stmt.query_map([], map_row)?;
        return Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?);
    };
    let mut stmt = conn.prepare(
        "SELECT n.id, n.body, n.updated_at FROM note n
         JOIN note_fts f ON f.rowid = n.id
         WHERE note_fts MATCH ?1
         ORDER BY n.updated_at DESC, n.id DESC",
    )?;
    let rows = stmt.query_map([fts], map_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn get(conn: &Connection, id: i64) -> Result<Note, StoreError> {
    conn.query_row(
        "SELECT id, body, updated_at FROM note WHERE id = ?1",
        [id],
        map_row,
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

/// Une nouvelle note vide.
pub fn create(conn: &Connection) -> Result<Note, StoreError> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO note (body, created_at, updated_at) VALUES ('', ?1, ?1)",
        [now],
    )?;
    get(conn, conn.last_insert_rowid())
}

pub fn save(conn: &Connection, id: i64, body: &str) -> Result<Note, StoreError> {
    let changed = conn.execute(
        "UPDATE note SET body = ?1, updated_at = ?2 WHERE id = ?3",
        params![body, now_ms(), id],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    get(conn, id)
}

pub fn delete(conn: &Connection, id: i64) -> Result<(), StoreError> {
    if conn.execute("DELETE FROM note WHERE id = ?1", [id])? == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

#[cfg(test)]
// `assert!(x.is_empty())` se lit mieux qu'une comparaison avec un tableau vide.
#[allow(clippy::assert_is_empty)]
mod tests {
    use super::*;
    use crate::voice::store::test_conn;

    #[test]
    fn title_is_first_non_empty_line_without_heading_marks() {
        assert_eq!(derive_title("\n\n## Courses  \n- pain"), "Courses");
        assert_eq!(derive_title("Idée\nsuite"), "Idée");
        assert_eq!(derive_title("  \n# \n"), "Sans titre");
        assert_eq!(derive_title(""), "Sans titre");
        let long = "mot ".repeat(40);
        let title = derive_title(&long);
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn fts_query_quotes_words_as_prefixes() {
        assert_eq!(
            fts_query("réunion  client").as_deref(),
            Some("\"réunion\"* \"client\"*")
        );
        assert_eq!(
            fts_query("a OR \"b\"").as_deref(),
            Some("\"a\"* \"OR\"* \"b\"*")
        );
        assert_eq!(fts_query(" -* ").as_deref(), None);
    }

    #[test]
    fn crud() {
        let conn = test_conn();
        let note = create(&conn).unwrap();
        assert_eq!(note.title, "Sans titre");
        let saved = save(&conn, note.id, "# Liste\ncafé").unwrap();
        assert_eq!(saved.title, "Liste");
        assert_eq!(get(&conn, note.id).unwrap().body, "# Liste\ncafé");
        assert!(matches!(save(&conn, 999, "x"), Err(StoreError::NotFound)));
        delete(&conn, note.id).unwrap();
        assert!(matches!(get(&conn, note.id), Err(StoreError::NotFound)));
        assert!(matches!(delete(&conn, note.id), Err(StoreError::NotFound)));
    }

    #[test]
    fn full_text_search_ignores_case_and_accents_and_follows_edits() {
        let conn = test_conn();
        let a = create(&conn).unwrap();
        save(&conn, a.id, "Réunion avec le client mardi").unwrap();
        let b = create(&conn).unwrap();
        save(&conn, b.id, "Liste de courses : café, pain").unwrap();

        let ids = |q: &str| -> Vec<i64> {
            list(&conn, Some(q))
                .unwrap()
                .into_iter()
                .map(|n| n.id)
                .collect()
        };
        assert_eq!(ids("reunion"), vec![a.id]);
        assert_eq!(ids("CAFE"), vec![b.id]);
        assert_eq!(ids("cli mar"), vec![a.id]);
        assert!(ids("absent").is_empty());
        assert_eq!(ids("  ").len(), 2);
        assert_eq!(list(&conn, None).unwrap().len(), 2);

        save(&conn, a.id, "Rien à voir").unwrap();
        assert!(ids("reunion").is_empty());
        delete(&conn, b.id).unwrap();
        assert!(ids("cafe").is_empty());
    }
}
