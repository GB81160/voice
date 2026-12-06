//! Dictionnaire personnel : mots à bien orthographier, et formes mal entendues à corriger.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::csv;
use super::matching::{match_key, replace_all, Replacement, Rule};
use super::{now_ms, ImportReport, StoreError};

/// Mot ou forme entendue le plus long accepté, en caractères.
pub const MAX_WORD_CHARS: usize = 100;

/// Un mot du dictionnaire. Avec `replacement_of`, la forme entendue `replacement_of`
/// est corrigée en `word`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DictionaryEntry {
    pub id: i64,
    pub word: String,
    pub replacement_of: Option<String>,
    pub starred: bool,
    /// Ajouté par Voice après une correction, pas à la main.
    pub auto_learned: bool,
    /// Heure Unix en millisecondes.
    pub created_at: i64,
}

/// Corrige chaque forme entendue de `entries` en son mot : mots entiers, casse et
/// accents ignorés, première lettre en majuscule quand la forme entendue ouvrait une
/// phrase. Les entrées sans forme entendue ne changent rien ici.
#[must_use]
pub fn apply_dictionary_replacements(text: &str, entries: &[DictionaryEntry]) -> String {
    let rules: Vec<Rule<'_>> = entries
        .iter()
        .filter_map(|e| {
            let heard = e.replacement_of.as_deref()?;
            Rule::new(heard, Replacement::MatchInitialCase(&e.word))
        })
        .collect();
    replace_all(text, &rules)
}

/// Les mots à donner au prompt du LLM : les favoris d'abord, puis les plus anciens d'abord, chaque
/// graphie une seule fois (casse ignorée).
#[must_use]
pub fn dictionary_prompt_terms(entries: &[DictionaryEntry]) -> Vec<String> {
    let mut ordered: Vec<&DictionaryEntry> = entries.iter().collect();
    ordered.sort_by_key(|e| (!e.starred, e.created_at, e.id));
    let mut seen = std::collections::HashSet::new();
    ordered
        .into_iter()
        .map(|e| e.word.trim())
        .filter(|w| !w.is_empty() && seen.insert(w.to_lowercase()))
        .map(str::to_owned)
        .collect()
}

/// Un mot et une forme entendue, nettoyés des espaces et vérifiés.
fn validate(
    word: &str,
    replacement_of: Option<&str>,
) -> Result<(String, Option<String>), StoreError> {
    let word = word.trim();
    if match_key(word).is_empty() {
        return Err(StoreError::EmptyWord);
    }
    let heard = replacement_of
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(str::to_owned);
    if let Some(heard) = &heard {
        if match_key(heard).is_empty() {
            return Err(StoreError::EmptyWord);
        }
    }
    if word.chars().count() > MAX_WORD_CHARS
        || heard
            .as_ref()
            .is_some_and(|h| h.chars().count() > MAX_WORD_CHARS)
    {
        return Err(StoreError::WordTooLong(MAX_WORD_CHARS));
    }
    Ok((word.to_owned(), heard))
}

const COLUMNS: &str = "id, word, replacement_of, starred, auto_learned, created_at";

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DictionaryEntry> {
    Ok(DictionaryEntry {
        id: row.get(0)?,
        word: row.get(1)?,
        replacement_of: row.get(2)?,
        starred: row.get(3)?,
        auto_learned: row.get(4)?,
        created_at: row.get(5)?,
    })
}

/// Toutes les entrées, les plus anciennes d'abord (l'interface trie).
pub fn list(conn: &Connection) -> Result<Vec<DictionaryEntry>, StoreError> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM dictionary ORDER BY id"))?;
    let rows = stmt.query_map([], map_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn get(conn: &Connection, id: i64) -> Result<DictionaryEntry, StoreError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM dictionary WHERE id = ?1"),
        [id],
        map_row,
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

/// L'entrée avec le même mot et la même forme entendue, autre que `except`.
fn find_same(
    conn: &Connection,
    word: &str,
    heard: Option<&str>,
    except: Option<i64>,
) -> Result<Option<DictionaryEntry>, StoreError> {
    let key = (match_key(word), heard.map(match_key));
    Ok(list(conn)?.into_iter().find(|e| {
        Some(e.id) != except
            && (
                match_key(&e.word),
                e.replacement_of.as_deref().map(match_key),
            ) == key
    }))
}

/// Ajoute un mot, à la main (`auto_learned` à false) ou appris par Voice.
pub fn add(
    conn: &Connection,
    word: &str,
    replacement_of: Option<&str>,
    auto_learned: bool,
) -> Result<DictionaryEntry, StoreError> {
    let (word, heard) = validate(word, replacement_of)?;
    if find_same(conn, &word, heard.as_deref(), None)?.is_some() {
        return Err(StoreError::DuplicateWord);
    }
    let created_at = now_ms();
    conn.execute(
        "INSERT INTO dictionary (word, replacement_of, starred, auto_learned, created_at)
         VALUES (?1, ?2, 0, ?3, ?4)",
        params![word, heard, auto_learned, created_at],
    )?;
    get(conn, conn.last_insert_rowid())
}

pub fn update(
    conn: &Connection,
    id: i64,
    word: &str,
    replacement_of: Option<&str>,
) -> Result<DictionaryEntry, StoreError> {
    let (word, heard) = validate(word, replacement_of)?;
    if find_same(conn, &word, heard.as_deref(), Some(id))?.is_some() {
        return Err(StoreError::DuplicateWord);
    }
    let changed = conn.execute(
        "UPDATE dictionary SET word = ?1, replacement_of = ?2 WHERE id = ?3",
        params![word, heard, id],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    get(conn, id)
}

pub fn set_starred(
    conn: &Connection,
    id: i64,
    starred: bool,
) -> Result<DictionaryEntry, StoreError> {
    let changed = conn.execute(
        "UPDATE dictionary SET starred = ?1 WHERE id = ?2",
        params![starred, id],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    get(conn, id)
}

pub fn delete(conn: &Connection, ids: &[i64]) -> Result<usize, StoreError> {
    let mut deleted = 0;
    for id in ids {
        deleted += conn.execute("DELETE FROM dictionary WHERE id = ?1", [id])?;
    }
    Ok(deleted)
}

/// En-tête écrit à l'export et sauté à l'import.
const CSV_HEADER: [&str; 2] = ["mot", "forme entendue"];

/// Importe des lignes `mot;forme entendue` (seconde colonne facultative). Une ligne déjà
/// présente dans le dictionnaire ou invalide est sautée.
pub fn import_csv(conn: &Connection, content: &str) -> Result<ImportReport, StoreError> {
    let rows = csv::parse(content)?;
    let mut report = ImportReport::default();
    for (index, row) in rows.iter().enumerate() {
        if index == 0 && csv::is_header(row, &CSV_HEADER) {
            continue;
        }
        let Some(word) = row.first() else {
            report.skipped += 1;
            continue;
        };
        match add(conn, word, row.get(1).map(String::as_str), false) {
            Ok(_) => report.added += 1,
            Err(StoreError::Sqlite(e)) => return Err(StoreError::Sqlite(e)),
            Err(_) => report.skipped += 1,
        }
    }
    Ok(report)
}

pub fn export_csv(conn: &Connection) -> Result<String, StoreError> {
    let mut rows = vec![CSV_HEADER.iter().map(ToString::to_string).collect()];
    rows.extend(
        list(conn)?
            .into_iter()
            .map(|e| vec![e.word, e.replacement_of.unwrap_or_default()]),
    );
    Ok(csv::write(&rows))
}

#[cfg(test)]
// `assert!(x.is_empty())` se lit mieux qu'une comparaison avec un tableau vide.
#[allow(clippy::assert_is_empty)]
mod tests {
    use super::*;
    use crate::voice::store::test_conn;

    fn entry(word: &str, heard: Option<&str>, starred: bool, created_at: i64) -> DictionaryEntry {
        DictionaryEntry {
            id: created_at,
            word: word.to_owned(),
            replacement_of: heard.map(str::to_owned),
            starred,
            auto_learned: false,
            created_at,
        }
    }

    #[test]
    fn corrects_heard_forms_as_whole_words() {
        let entries = [
            entry("Kalidoc", Some("kali doc"), false, 1),
            entry("Webinox", Some("ouèbe inox"), false, 2),
            entry("Claire", None, false, 3),
        ];
        assert_eq!(
            apply_dictionary_replacements("j'utilise kali doc et ouèbe inox.", &entries),
            "j'utilise Kalidoc et Webinox."
        );
        // Les entrées sans forme entendue ne changent rien.
        assert_eq!(
            apply_dictionary_replacements("une eau claire", &entries),
            "une eau claire"
        );
        assert_eq!(
            apply_dictionary_replacements("kalidocboard", &entries),
            "kalidocboard"
        );
    }

    #[test]
    fn capitalises_a_lowercase_word_at_sentence_start() {
        let entries = [entry("surecart", Some("sure carte"), false, 1)];
        assert_eq!(
            apply_dictionary_replacements("Sure carte marche. Avec sure carte.", &entries),
            "Surecart marche. Avec surecart."
        );
    }

    #[test]
    fn keeps_the_word_casing_otherwise() {
        let entries = [entry("iPhone", Some("aïe phone"), false, 1)];
        assert_eq!(
            apply_dictionary_replacements("mon aie phone", &entries),
            "mon iPhone"
        );
    }

    #[test]
    fn prompt_terms_put_starred_first_and_drop_duplicates() {
        let entries = [
            entry("Rodez", None, false, 1),
            entry("Kalidoc", Some("kali doc"), true, 3),
            entry("rodez", None, false, 2),
            entry("  ", None, true, 4),
            entry("SureCart", None, false, 5),
        ];
        assert_eq!(
            dictionary_prompt_terms(&entries),
            vec!["Kalidoc", "Rodez", "SureCart"]
        );
        assert!(dictionary_prompt_terms(&[]).is_empty());
    }

    #[test]
    fn crud_and_validation() {
        let conn = test_conn();
        let word = add(&conn, " Kalidoc ", Some(" "), false).unwrap();
        assert_eq!(word.word, "Kalidoc");
        assert_eq!(word.replacement_of, None);
        assert!(matches!(
            add(&conn, "kalidoc", None, false),
            Err(StoreError::DuplicateWord)
        ));
        let pair = add(&conn, "Kalidoc", Some("kali doc"), true).unwrap();
        assert!(pair.auto_learned);
        assert!(matches!(
            add(&conn, "…", None, false),
            Err(StoreError::EmptyWord)
        ));
        assert!(matches!(
            add(&conn, &"a".repeat(MAX_WORD_CHARS + 1), None, false),
            Err(StoreError::WordTooLong(_))
        ));

        let starred = set_starred(&conn, pair.id, true).unwrap();
        assert!(starred.starred);
        let updated = update(&conn, pair.id, "Kalidoc", Some("hubby dash")).unwrap();
        assert_eq!(updated.replacement_of.as_deref(), Some("hubby dash"));
        assert!(updated.starred);
        assert!(matches!(
            update(&conn, pair.id, "kalidoc", None),
            Err(StoreError::DuplicateWord)
        ));
        assert!(matches!(
            set_starred(&conn, 999, true),
            Err(StoreError::NotFound)
        ));
        assert_eq!(delete(&conn, &[word.id, pair.id]).unwrap(), 2);
        assert!(list(&conn).unwrap().is_empty());
    }

    #[test]
    fn csv_round_trip() {
        let conn = test_conn();
        add(&conn, "Kalidoc", Some("kali doc"), false).unwrap();
        add(&conn, "Rodez", None, false).unwrap();
        let exported = export_csv(&conn).unwrap();
        assert!(exported.contains("Rodez;\r\n"));

        let other = test_conn();
        let report = import_csv(&other, &exported).unwrap();
        assert_eq!(report.added, 2);
        assert_eq!(report.skipped, 0);
        let again = import_csv(&other, &exported).unwrap();
        assert_eq!(again.skipped, 2);
        let words: Vec<(String, Option<String>)> = list(&other)
            .unwrap()
            .into_iter()
            .map(|e| (e.word, e.replacement_of))
            .collect();
        assert_eq!(
            words,
            vec![
                ("Kalidoc".to_owned(), Some("kali doc".to_owned())),
                ("Rodez".to_owned(), None)
            ]
        );
    }

    #[test]
    fn import_accepts_a_single_column() {
        let conn = test_conn();
        let report = import_csv(&conn, "Webinox\nSureCart\n").unwrap();
        assert_eq!(report.added, 2);
    }
}
