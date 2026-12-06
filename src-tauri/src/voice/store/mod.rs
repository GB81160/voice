//! Les données propres à Voice : dictionnaire, snippets, styles et notes, dans `voice.db`
//! à côté du `history.db` hérité. Contrairement à `history.db`, cette base appartient
//! à Voice seul : elle utilise donc de simples migrations versionnées.
//!
//! Les statistiques de dictée vivent avec l'Historique dans `history.db` (voir [`stats`] et
//! [`dictations`]). Les réunions ([`meetings`]) sont ici, gardées jusqu'à leur suppression.

pub mod csv;
pub mod dictations;
pub mod dictionary;
pub mod matching;
pub mod meetings;
pub mod notes;
pub mod snippets;
pub mod stats;
pub mod style;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::Connection;
use rusqlite_migration::{Migrations, M};
use serde::{Deserialize, Serialize};
use specta::Type;
use thiserror::Error;

/// Schéma de `voice.db`, appliqué dans l'ordre (suivi par `user_version`).
const MIGRATIONS: &[M<'static>] = &[
    M::up(
        "CREATE TABLE dictionary (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        word TEXT NOT NULL,
        replacement_of TEXT,
        starred INTEGER NOT NULL DEFAULT 0,
        auto_learned INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE snippet (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        trigger TEXT NOT NULL,
        expansion TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE style_family (
        family TEXT PRIMARY KEY,
        tone TEXT NOT NULL
    );
    CREATE TABLE style_app (
        exe TEXT PRIMARY KEY,
        family TEXT NOT NULL
    );
    CREATE TABLE voice_setting (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    CREATE TABLE note (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        body TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE VIRTUAL TABLE note_fts USING fts5(
        body,
        content = 'note',
        content_rowid = 'id',
        tokenize = 'unicode61 remove_diacritics 2'
    );
    CREATE TRIGGER note_ai AFTER INSERT ON note BEGIN
        INSERT INTO note_fts(rowid, body) VALUES (new.id, new.body);
    END;
    CREATE TRIGGER note_ad AFTER DELETE ON note BEGIN
        INSERT INTO note_fts(note_fts, rowid, body) VALUES ('delete', old.id, old.body);
    END;
    CREATE TRIGGER note_au AFTER UPDATE ON note BEGIN
        INSERT INTO note_fts(note_fts, rowid, body) VALUES ('delete', old.id, old.body);
        INSERT INTO note_fts(rowid, body) VALUES (new.id, new.body);
    END;",
    ),
    // Jalon 5 : les réunions et leurs segments transcrits.
    M::up(
        "CREATE TABLE meeting (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        title TEXT NOT NULL,
        started_at INTEGER NOT NULL,
        duration_ms INTEGER NOT NULL DEFAULT 0,
        ended INTEGER NOT NULL DEFAULT 0,
        audio_path TEXT,
        summary TEXT,
        summary_state TEXT NOT NULL DEFAULT 'none'
    );
    CREATE TABLE meeting_segment (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        meeting_id INTEGER NOT NULL REFERENCES meeting(id) ON DELETE CASCADE,
        start_ms INTEGER NOT NULL,
        end_ms INTEGER NOT NULL,
        text TEXT NOT NULL
    );
    CREATE INDEX meeting_segment_by_meeting ON meeting_segment(meeting_id, start_ms);",
    ),
];

/// Erreurs du stockage de données de Voice. Les messages s'affichent dans l'interface.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("Base de données Voice : {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Mise à jour de la base de données Voice impossible : {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("Fichier illisible ou inaccessible : {0}")]
    Io(#[from] std::io::Error),
    #[error("Fichier CSV mal formé : guillemet non fermé (ligne {0})")]
    Csv(usize),
    #[error("Élément introuvable")]
    NotFound,
    #[error("Le mot est vide")]
    EmptyWord,
    #[error("Le mot dépasse {0} caractères")]
    WordTooLong(usize),
    #[error("Ce mot est déjà dans le dictionnaire")]
    DuplicateWord,
    #[error("Le déclencheur est vide")]
    EmptyTrigger,
    #[error("Le texte de l'extrait est vide")]
    EmptyExpansion,
    #[error("Le texte de l'extrait dépasse {0} caractères")]
    ExpansionTooLong(usize),
    #[error("Un extrait utilise déjà ce déclencheur")]
    DuplicateTrigger,
    #[error("Le titre est vide")]
    EmptyTitle,
    #[error("Base de données Voice indisponible")]
    Poisoned,
}

/// Résultat d'un import CSV.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub added: u32,
    pub updated: u32,
    /// Lignes déjà présentes, invalides ou incomplètes.
    pub skipped: u32,
}

/// Données que l'utilisateur peut effacer depuis les réglages de confidentialité.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum EraseCategory {
    /// Historique et statistiques.
    Dictations,
    Dictionary,
    Snippets,
    Notes,
}

/// Heure actuelle en millisecondes Unix.
pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Amène `conn` au dernier schéma et remplit les styles par défaut.
fn prepare(conn: &mut Connection) -> Result<(), StoreError> {
    conn.pragma_update(None, "foreign_keys", true)?;
    Migrations::from_slice(MIGRATIONS).to_latest(conn)?;
    style::seed_defaults(conn)?;
    Ok(())
}

/// Le stockage de données de Voice, partagé comme état Tauri.
pub struct VoiceStore {
    conn: Mutex<Connection>,
}

impl VoiceStore {
    /// Ouvre (ou crée) `voice.db` à `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path)?;
        prepare(&mut conn)?;
        tracing::info!(target: "voice::store", "base Voice prête");
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Un stockage gardé en mémoire, utilisé quand `voice.db` ne peut pas être ouvert, pour que
    /// l'app démarre quand même (rien n'est enregistré).
    pub fn in_memory() -> Result<Self, StoreError> {
        let mut conn = Connection::open_in_memory()?;
        prepare(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Ouvre `voice.db` dans le dossier de données de l'app pour l'état Tauri. Si cela
    /// échoue, l'app démarre quand même, avec un stockage gardé en mémoire (journalisé comme
    /// erreur) ; `None` seulement si même cela échoue.
    #[must_use]
    pub fn open_for_app(app: &tauri::AppHandle) -> Option<std::sync::Arc<Self>> {
        let opened = crate::portable::app_data_dir(app)
            .map_err(|e| e.to_string())
            .and_then(|dir| Self::open(&dir.join("voice.db")).map_err(|e| e.to_string()));
        let store = match opened {
            Ok(store) => Ok(store),
            Err(e) => {
                tracing::error!(target: "voice::store", erreur = %e, "voice.db inaccessible, données gardées en mémoire");
                Self::in_memory()
            }
        };
        match store {
            Ok(store) => Some(std::sync::Arc::new(store)),
            Err(e) => {
                tracing::error!(target: "voice::store", erreur = %e, "base Voice indisponible");
                None
            }
        }
    }

    /// La connexion, pour les fonctions des sous-modules.
    pub fn conn(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::Poisoned)
    }

    /// Efface le dictionnaire, les snippets et/ou les notes. Les dictées relèvent de l'Historique
    /// (`HistoryManager::erase_dictations`).
    pub fn erase(&self, categories: &[EraseCategory]) -> Result<(), StoreError> {
        let conn = self.conn()?;
        for category in categories {
            let sql = match category {
                EraseCategory::Dictations => continue,
                EraseCategory::Dictionary => "DELETE FROM dictionary",
                EraseCategory::Snippets => "DELETE FROM snippet",
                EraseCategory::Notes => "DELETE FROM note",
            };
            conn.execute(sql, [])?;
            tracing::info!(target: "voice::store", categorie = ?category, "données effacées");
        }
        Ok(())
    }

    /// Le dictionnaire actuel, pour le pipeline de transcription.
    pub fn dictionary(&self) -> Result<Vec<dictionary::DictionaryEntry>, StoreError> {
        let conn = self.conn()?;
        dictionary::list(&conn)
    }

    /// Les snippets actuels, pour le pipeline de transcription.
    pub fn snippets(&self) -> Result<Vec<snippets::Snippet>, StoreError> {
        let conn = self.conn()?;
        snippets::list(&conn)
    }

    /// La configuration des styles, pour le pipeline de transcription.
    pub fn style(&self) -> Result<style::StyleConfig, StoreError> {
        let conn = self.conn()?;
        style::get(&conn)
    }
}

/// Une base en mémoire préparée pour les tests.
#[cfg(test)]
pub(crate) fn test_conn() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    prepare(&mut conn).unwrap();
    conn
}

#[cfg(test)]
// `assert!(x.is_empty())` se lit mieux qu'une comparaison avec un tableau vide.
#[allow(clippy::assert_is_empty)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_valid() {
        Migrations::from_slice(MIGRATIONS).validate().unwrap();
    }

    #[test]
    fn opening_twice_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.db");
        {
            let store = VoiceStore::open(&path).unwrap();
            dictionary::add(&store.conn().unwrap(), "Kalidoc", None, false).unwrap();
        }
        let store = VoiceStore::open(&path).unwrap();
        assert_eq!(store.dictionary().unwrap().len(), 1);
        assert_eq!(store.style().unwrap().families.len(), 5);
    }

    #[test]
    fn erase_clears_only_the_chosen_categories() {
        let store = VoiceStore::in_memory().unwrap();
        {
            let conn = store.conn().unwrap();
            dictionary::add(&conn, "Kalidoc", None, false).unwrap();
            snippets::add(&conn, "sig", "Camille").unwrap();
            let note = notes::create(&conn).unwrap();
            notes::save(&conn, note.id, "café").unwrap();
        }
        store
            .erase(&[
                EraseCategory::Dictionary,
                EraseCategory::Notes,
                EraseCategory::Dictations,
            ])
            .unwrap();
        let conn = store.conn().unwrap();
        assert!(dictionary::list(&conn).unwrap().is_empty());
        assert!(notes::list(&conn, None).unwrap().is_empty());
        assert!(notes::list(&conn, Some("cafe")).unwrap().is_empty());
        assert_eq!(snippets::list(&conn).unwrap().len(), 1);
    }
}
