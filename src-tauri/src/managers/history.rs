use anyhow::{anyhow, Result};
use chrono::{DateTime, Local, Utc};
use log::{debug, error, info, warn};
use rusqlite::{params, Connection, OptionalExtension};
use rusqlite_migration::{MigrationDefinitionError, Migrations, M};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tauri::AppHandle;
use tauri_specta::Event;

use crate::language_detection::{LanguageDecision, LanguageSource};
use crate::voice::store::dictations::{self, HistoryItem};
use crate::voice::store::stats::{self, HistoryUpdated, StatsUpdated, VoiceStats};

/// Voice : fréquence de la purge des 30 jours après celle du démarrage.
const PURGE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Migrations de la base de l'historique des transcriptions.
/// Chaque migration est appliquée dans l'ordre. La bibliothèque suit les migrations
/// déjà appliquées grâce au pragma user_version de SQLite.
///
/// Note : pour les utilisateurs qui viennent de tauri-plugin-sql, migrate_from_tauri_plugin_sql()
/// convertit l'ancien suivi par la table _sqlx_migrations vers le pragma user_version,
/// ce qui évite de rejouer les migrations sur les bases existantes.
static MIGRATIONS: &[M] = &[
    M::up(
        "CREATE TABLE IF NOT EXISTS transcription_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            file_name TEXT NOT NULL,
            timestamp INTEGER NOT NULL,
            saved BOOLEAN NOT NULL DEFAULT 0,
            title TEXT NOT NULL,
            transcription_text TEXT NOT NULL
        );",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_processed_text TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_prompt TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_requested BOOLEAN NOT NULL DEFAULT 0;"),
];

/// Colonnes nullables ajoutées hors de [`MIGRATIONS`] ; voir
/// [`HistoryManager::apply_migrations`].
const ADDED_COLUMNS: &[&str] = &["source_name", "language", "language_source"];

/// Toutes les colonnes à partir desquelles une [`HistoryEntry`] est lue.
const ENTRY_COLUMNS: &str = "id, file_name, timestamp, saved, title, transcription_text, \
    post_processed_text, post_process_prompt, post_process_requested, source_name, language, \
    language_source";

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct PaginatedHistory {
    pub entries: Vec<HistoryEntry>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
#[serde(tag = "action")]
pub enum HistoryUpdatePayload {
    #[serde(rename = "added")]
    Added { entry: HistoryEntry },
    #[serde(rename = "updated")]
    Updated { entry: HistoryEntry },
    #[serde(rename = "deleted")]
    Deleted { id: i64 },
    #[serde(rename = "toggled")]
    Toggled { id: i64 },
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct HistoryEntry {
    pub id: i64,
    pub file_name: String,
    pub timestamp: i64,
    pub saved: bool,
    pub title: String,
    pub transcription_text: String,
    pub post_processed_text: Option<String>,
    pub post_process_prompt: Option<String>,
    pub post_process_requested: bool,
    /// Le nom du fichier dont cette entrée a été transcrite ; `None` pour une
    /// dictée.
    pub source_name: Option<String>,
    /// La langue dans laquelle elle a été transcrite, quand elle est connue.
    pub language: Option<String>,
    /// Comment cette langue a été choisie ; `None` avant qu'elle soit enregistrée.
    pub language_source: Option<LanguageSource>,
}

pub struct HistoryManager {
    app_handle: AppHandle,
    recordings_dir: PathBuf,
    db_path: PathBuf,
}

/// La langue d'une transcription, sous la forme de ses deux colonnes.
fn split_language(language: Option<LanguageDecision>) -> (Option<String>, Option<LanguageSource>) {
    match language {
        Some(decision) => (decision.language, Some(decision.source)),
        None => (None, None),
    }
}

impl HistoryManager {
    pub fn new(app_handle: &AppHandle) -> Result<Self> {
        // Voice : les dictées ne sont stockées qu'en texte, donc le dossier des
        // enregistrements n'est jamais créé. Le chemin est gardé pour supprimer les fichiers
        // restants des entrées qui en ont un.
        let app_data_dir = crate::portable::app_data_dir(app_handle)?;
        let recordings_dir = app_data_dir.join("recordings");
        let db_path = app_data_dir.join("history.db");

        let manager = Self {
            app_handle: app_handle.clone(),
            recordings_dir,
            db_path,
        };

        // Initialise la base et lance les migrations de façon synchrone
        manager.init_database()?;

        Ok(manager)
    }

    fn init_database(&self) -> Result<()> {
        info!("Initializing database at {:?}", self.db_path);

        let mut conn = Connection::open(&self.db_path)?;

        // Gère la migration de tauri-plugin-sql vers rusqlite_migration
        // tauri-plugin-sql utilisait la table _sqlx_migrations, rusqlite_migration utilise le pragma user_version
        self.migrate_from_tauri_plugin_sql(&conn)?;

        // Valide les migrations dans les builds de debug
        #[cfg(debug_assertions)]
        Migrations::new(MIGRATIONS.to_vec())
            .validate()
            .expect("Invalid migrations");

        // Lit la version actuelle avant la migration
        let version_before: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        debug!("Database version before migration: {}", version_before);

        Self::apply_migrations(&mut conn)?;

        // Lit la version après la migration
        let version_after: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if version_after > version_before {
            info!(
                "Database migrated from version {} to {}",
                version_before, version_after
            );
        } else {
            debug!("Database already at latest version {}", version_after);
        }

        Ok(())
    }

    /// Met le schéma à jour. Une base issue d'une version plus récente s'ouvre telle quelle :
    /// les migrations ne font qu'ajouter des colonnes, et chaque requête nomme ses colonnes.
    fn apply_migrations(conn: &mut Connection) -> Result<()> {
        match Migrations::new(MIGRATIONS.to_vec()).to_latest(conn) {
            Err(rusqlite_migration::Error::MigrationDefinition(
                MigrationDefinitionError::DatabaseTooFarAhead,
            )) => {
                warn!("history.db is from a newer version of Voice; opening it without migrating")
            }
            other => other?,
        }

        // Pas une migration : un user_version plus élevé ferait refuser la base aux builds
        // publiés, alors qu'une colonne nullable en plus leur est invisible.
        for column in ADDED_COLUMNS {
            if !Self::has_column(conn, column)? {
                conn.execute(
                    &format!("ALTER TABLE transcription_history ADD COLUMN {column} TEXT"),
                    [],
                )?;
                info!("Added the {column} column to transcription history");
            }
        }

        // Voice : nom de l'app, durée de parole et statistiques cumulées, ajoutés de la
        // même façon (sans incrémenter user_version).
        dictations::ensure_schema(conn)?;

        Ok(())
    }

    fn has_column(conn: &Connection, name: &str) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('transcription_history') WHERE name = ?1",
            [name],
            |row| row.get(0),
        )?)
    }

    /// Migre du suivi des migrations de tauri-plugin-sql vers celui de rusqlite_migration.
    /// tauri-plugin-sql utilisait une table _sqlx_migrations, alors que rusqlite_migration utilise
    /// le pragma user_version de SQLite. Cette fonction vérifie si l'ancien système était utilisé
    /// et règle user_version en conséquence pour que les migrations ne soient pas rejouées.
    fn migrate_from_tauri_plugin_sql(&self, conn: &Connection) -> Result<()> {
        // Vérifie si l'ancienne table _sqlx_migrations existe
        let has_sqlx_migrations: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);

        if !has_sqlx_migrations {
            return Ok(());
        }

        // Vérifie le user_version actuel
        let current_version: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if current_version > 0 {
            // Déjà migré vers le système rusqlite_migration
            return Ok(());
        }

        // Lit la version la plus haute dans l'ancienne table des migrations
        let old_version: i32 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        if old_version > 0 {
            info!(
                "Migrating from tauri-plugin-sql (version {}) to rusqlite_migration",
                old_version
            );

            // Règle user_version pour correspondre à l'état de l'ancienne migration
            conn.pragma_update(None, "user_version", old_version)?;

            // Supprime éventuellement l'ancienne table des migrations (la garder ne gêne pas)
            // conn.execute("DROP TABLE IF EXISTS _sqlx_migrations", [])?;

            info!(
                "Migration tracking converted: user_version set to {}",
                old_version
            );
        }

        Ok(())
    }

    fn get_connection(&self) -> Result<Connection> {
        Ok(Connection::open(&self.db_path)?)
    }

    fn map_history_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
        Ok(HistoryEntry {
            id: row.get("id")?,
            file_name: row.get("file_name")?,
            timestamp: row.get("timestamp")?,
            saved: row.get("saved")?,
            title: row.get("title")?,
            transcription_text: row.get("transcription_text")?,
            post_processed_text: row.get("post_processed_text")?,
            post_process_prompt: row.get("post_process_prompt")?,
            post_process_requested: row.get("post_process_requested")?,
            source_name: row.get("source_name")?,
            language: row.get("language")?,
            language_source: row
                .get::<_, Option<String>>("language_source")?
                .as_deref()
                .and_then(LanguageSource::parse),
        })
    }

    /// Enregistre une nouvelle entrée d'historique dans la base. Voice : `file_name` est vide,
    /// une dictée n'a pas de fichier d'enregistrement.
    pub fn save_entry(
        &self,
        file_name: String,
        transcription_text: String,
        post_process_requested: bool,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        language: Option<LanguageDecision>,
    ) -> Result<HistoryEntry> {
        let (language, language_source) = split_language(language);
        let entry = self.insert_entry(HistoryEntry {
            id: 0,
            file_name,
            timestamp: Utc::now().timestamp(),
            saved: false,
            title: String::new(),
            transcription_text,
            post_processed_text,
            post_process_prompt,
            post_process_requested,
            source_name: None,
            language,
            language_source,
        })?;

        // Voice : les mots comptent dans les statistiques cumulées, qui survivent
        // à la purge des 30 jours.
        let final_text = entry
            .post_processed_text
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(&entry.transcription_text);
        dictations::count_saved(
            &self.get_connection()?,
            stats::local_day(entry.timestamp),
            final_text,
        )?;

        self.cleanup_old_entries()?;
        self.notify_history_changed();
        self.notify_stats_changed();

        Ok(entry)
    }

    /// Insère `entry`, renseigne son id et son titre, et l'annonce.
    fn insert_entry(&self, mut entry: HistoryEntry) -> Result<HistoryEntry> {
        entry.title = self.format_timestamp_title(entry.timestamp);

        let conn = self.get_connection()?;
        conn.execute(
            "INSERT INTO transcription_history (
                file_name,
                timestamp,
                saved,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                post_process_requested,
                source_name,
                language,
                language_source
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                &entry.file_name,
                entry.timestamp,
                entry.saved,
                &entry.title,
                &entry.transcription_text,
                &entry.post_processed_text,
                &entry.post_process_prompt,
                entry.post_process_requested,
                &entry.source_name,
                &entry.language,
                entry.language_source.map(LanguageSource::as_str),
            ],
        )?;
        entry.id = conn.last_insert_rowid();

        debug!("Saved history entry with id {}", entry.id);

        // Émet un événement typé pour les mises à jour du front en temps réel
        if let Err(e) = (HistoryUpdatePayload::Added {
            entry: entry.clone(),
        })
        .emit(&self.app_handle)
        {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(entry)
    }

    /// Met à jour une entrée d'historique existante avec de nouveaux résultats de transcription (utilisé par le nouvel essai).
    pub fn update_transcription(
        &self,
        id: i64,
        transcription_text: String,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        language: Option<LanguageDecision>,
    ) -> Result<HistoryEntry> {
        let (language, language_source) = split_language(language);
        let conn = self.get_connection()?;
        let updated = conn.execute(
            "UPDATE transcription_history
             SET transcription_text = ?1,
                 post_processed_text = ?2,
                 post_process_prompt = ?3,
                 language = ?4,
                 language_source = ?5
             WHERE id = ?6",
            params![
                transcription_text,
                post_processed_text,
                post_process_prompt,
                language,
                language_source.map(LanguageSource::as_str),
                id
            ],
        )?;

        if updated == 0 {
            return Err(anyhow!("History entry {} not found", id));
        }

        let entry = conn.query_row(
            &format!("SELECT {ENTRY_COLUMNS} FROM transcription_history WHERE id = ?1"),
            params![id],
            Self::map_history_entry,
        )?;

        debug!("Updated transcription for history entry {}", id);

        if let Err(e) = (HistoryUpdatePayload::Updated {
            entry: entry.clone(),
        })
        .emit(&self.app_handle)
        {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(entry)
    }

    /// Voice : efface toute entrée de plus de 30 jours, enregistrée ou non (PRD).
    /// Les réglages de rétention hérités (limite en nombre, autres durées) ne
    /// s'appliquent plus ; ils sont seulement journalisés.
    pub fn cleanup_old_entries(&self) -> Result<()> {
        debug!(
            "Fixed 30-day retention; ignoring the inherited retention settings ({:?}, limit {})",
            crate::settings::get_recording_retention_period(&self.app_handle),
            crate::settings::get_history_limit(&self.app_handle)
        );
        let conn = self.get_connection()?;
        let cutoff = dictations::retention_cutoff(Utc::now().timestamp());
        let (deleted, files) = dictations::purge_older_than(&conn, cutoff)?;
        self.remove_leftover_files(&files);
        if deleted > 0 {
            info!("Purged {} history entries older than 30 days", deleted);
            self.notify_history_changed();
        }
        Ok(())
    }

    /// Voice : purge maintenant, puis toutes les 24 heures tant que le gestionnaire
    /// existe.
    pub fn start_retention_task(self: &Arc<Self>) {
        if let Err(e) = self.cleanup_old_entries() {
            error!("History purge failed: {}", e);
        }
        let weak: Weak<Self> = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("history-purge".into())
            .spawn(move || loop {
                std::thread::sleep(PURGE_INTERVAL);
                let Some(manager) = weak.upgrade() else {
                    break;
                };
                if let Err(e) = manager.cleanup_old_entries() {
                    error!("History purge failed: {}", e);
                }
            });
        if let Err(e) = spawned {
            error!("Could not start the daily history purge: {}", e);
        }
    }

    /// Supprime les fichiers d'enregistrement laissés par les entrées héritées (Voice n'en écrit aucun).
    fn remove_leftover_files(&self, files: &[String]) {
        for file_name in files {
            let file_path = self.recordings_dir.join(file_name);
            if file_path.is_file() {
                if let Err(e) = fs::remove_file(&file_path) {
                    error!("Failed to delete audio file {}: {}", file_name, e);
                }
            }
        }
    }

    /// Voice : signale à l'interface que l'historique a changé (`history-updated`).
    fn notify_history_changed(&self) {
        if let Err(e) = HistoryUpdated.emit(&self.app_handle) {
            error!("Failed to emit history-updated event: {}", e);
        }
    }

    /// Voice : envoie les nouveaux chiffres (`stats-updated`).
    fn notify_stats_changed(&self) {
        match self.stats() {
            Ok(stats) => {
                if let Err(e) = StatsUpdated(stats).emit(&self.app_handle) {
                    error!("Failed to emit stats-updated event: {}", e);
                }
            }
            Err(e) => error!("Failed to compute statistics: {}", e),
        }
    }

    /// Voice : une page de dictées pour l'interface (voir
    /// [`dictations::list`]).
    pub fn list_items(
        &self,
        query: Option<&str>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<HistoryItem>> {
        Ok(dictations::list(
            &self.get_connection()?,
            query,
            offset,
            limit,
        )?)
    }

    /// Voice : la transcription brute de l'entrée `id`.
    pub fn raw_text(&self, id: i64) -> Result<String> {
        dictations::raw_text(&self.get_connection()?, id)?
            .ok_or_else(|| anyhow!("Dictée introuvable"))
    }

    /// Voice : supprime toutes les entrées. Les statistiques restent.
    pub fn clear_all(&self) -> Result<()> {
        let files = dictations::clear(&self.get_connection()?)?;
        self.remove_leftover_files(&files);
        info!("History cleared");
        self.notify_history_changed();
        Ok(())
    }

    /// Voice : supprime toutes les entrées et les statistiques (« Effacer mes
    /// données », catégorie dictées).
    pub fn erase_dictations(&self) -> Result<()> {
        let files = dictations::erase_all(&self.get_connection()?)?;
        self.remove_leftover_files(&files);
        info!("Dictations and statistics erased");
        self.notify_history_changed();
        self.notify_stats_changed();
        Ok(())
    }

    /// Voice : enregistre, pour la dictée sauvegardée sous `entry_id` (l'id de
    /// l'entrée renvoyé par `save_entry`), l'exécutable de l'app dans laquelle elle a été
    /// dictée (tel que le donne `voice::context::foreground_exe_name`) et
    /// la durée de la parole en millisecondes. La durée alimente les mots
    /// par minute et le temps gagné ; seul le premier appel pour une entrée compte
    /// dans ces chiffres.
    pub fn record_dictation_details(
        &self,
        entry_id: i64,
        app_name: Option<&str>,
        duration_ms: u64,
    ) -> Result<()> {
        let found =
            dictations::record_details(&self.get_connection()?, entry_id, app_name, duration_ms)?;
        if !found {
            return Err(anyhow!("History entry {} not found", entry_id));
        }
        self.notify_history_changed();
        self.notify_stats_changed();
        Ok(())
    }

    /// Voice : les statistiques à la date du jour.
    pub fn stats(&self) -> Result<VoiceStats> {
        Ok(dictations::statistics(
            &self.get_connection()?,
            Local::now().date_naive(),
        )?)
    }

    pub async fn get_history_entries(
        &self,
        cursor: Option<i64>,
        limit: Option<usize>,
    ) -> Result<PaginatedHistory> {
        let conn = self.get_connection()?;
        let limit = limit.map(|l| l.min(100));

        let mut entries: Vec<HistoryEntry> = match (cursor, limit) {
            (Some(cursor_id), Some(lim)) => {
                let fetch_count = (lim + 1) as i64;
                let mut stmt = conn.prepare(&format!(
                    "SELECT {ENTRY_COLUMNS}
                     FROM transcription_history
                     WHERE id < ?1
                     ORDER BY id DESC
                     LIMIT ?2"
                ))?;
                let result = stmt
                    .query_map(params![cursor_id, fetch_count], Self::map_history_entry)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                result
            }
            (None, Some(lim)) => {
                let fetch_count = (lim + 1) as i64;
                let mut stmt = conn.prepare(&format!(
                    "SELECT {ENTRY_COLUMNS}
                     FROM transcription_history
                     ORDER BY id DESC
                     LIMIT ?1"
                ))?;
                let result = stmt
                    .query_map(params![fetch_count], Self::map_history_entry)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                result
            }
            (_, None) => {
                let mut stmt = conn.prepare(&format!(
                    "SELECT {ENTRY_COLUMNS}
                     FROM transcription_history
                     ORDER BY id DESC"
                ))?;
                let result = stmt
                    .query_map([], Self::map_history_entry)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                result
            }
        };

        let has_more = limit.is_some_and(|lim| entries.len() > lim);
        if has_more {
            entries.pop();
        }

        Ok(PaginatedHistory { entries, has_more })
    }

    #[cfg(test)]
    fn get_latest_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS}
             FROM transcription_history
             ORDER BY timestamp DESC
             LIMIT 1"
        ))?;

        let entry = stmt.query_row([], Self::map_history_entry).optional()?;
        Ok(entry)
    }

    /// Renvoie la dernière dictée dont le texte transcrit n'est pas vide. Les fichiers sont
    /// exclus : la transcription d'un long fichier n'est jamais la « dernière transcription ».
    pub fn get_latest_completed_entry(&self) -> Result<Option<HistoryEntry>> {
        let conn = self.get_connection()?;
        Self::get_latest_completed_entry_with_conn(&conn)
    }

    fn get_latest_completed_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS}
             FROM transcription_history
             WHERE transcription_text != '' AND source_name IS NULL
             ORDER BY timestamp DESC
             LIMIT 1"
        ))?;

        let entry = stmt.query_row([], Self::map_history_entry).optional()?;
        Ok(entry)
    }

    pub async fn toggle_saved_status(&self, id: i64) -> Result<()> {
        let conn = self.get_connection()?;

        // Lit l'état d'enregistrement actuel
        let current_saved: bool = conn.query_row(
            "SELECT saved FROM transcription_history WHERE id = ?1",
            params![id],
            |row| row.get("saved"),
        )?;

        let new_saved = !current_saved;

        conn.execute(
            "UPDATE transcription_history SET saved = ?1 WHERE id = ?2",
            params![new_saved, id],
        )?;

        debug!("Toggled saved status for entry {}: {}", id, new_saved);

        // Émet l'événement de mise à jour de l'historique
        if let Err(e) = (HistoryUpdatePayload::Toggled { id }).emit(&self.app_handle) {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }

    pub fn get_audio_file_path(&self, file_name: &str) -> PathBuf {
        self.recordings_dir.join(file_name)
    }

    pub async fn get_entry_by_id(&self, id: i64) -> Result<Option<HistoryEntry>> {
        let conn = self.get_connection()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS}
             FROM transcription_history
             WHERE id = ?1"
        ))?;

        let entry = stmt.query_row([id], Self::map_history_entry).optional()?;

        Ok(entry)
    }

    pub async fn delete_entry(&self, id: i64) -> Result<()> {
        let conn = self.get_connection()?;

        // Récupère l'entrée pour trouver le nom du fichier
        if let Some(entry) = self.get_entry_by_id(id).await? {
            // Supprime d'abord le fichier audio
            let file_path = self.get_audio_file_path(&entry.file_name);
            if !entry.file_name.is_empty() && file_path.is_file() {
                if let Err(e) = fs::remove_file(&file_path) {
                    error!("Failed to delete audio file {}: {}", entry.file_name, e);
                    // Poursuit la suppression en base même si celle du fichier échoue
                }
            }
        }

        // Supprime de la base
        conn.execute(
            "DELETE FROM transcription_history WHERE id = ?1",
            params![id],
        )?;

        debug!("Deleted history entry with id: {}", id);

        // Émet l'événement de mise à jour de l'historique
        if let Err(e) = (HistoryUpdatePayload::Deleted { id }).emit(&self.app_handle) {
            error!("Failed to emit history-updated event: {}", e);
        }
        self.notify_history_changed();

        Ok(())
    }

    fn format_timestamp_title(&self, timestamp: i64) -> String {
        if let Some(utc_datetime) = DateTime::from_timestamp(timestamp, 0) {
            // Convertit l'UTC vers le fuseau horaire local
            let local_datetime = utc_datetime.with_timezone(&Local);
            local_datetime.format("%B %e, %Y - %l:%M%p").to_string()
        } else {
            format!("Recording {}", timestamp)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params, Connection};

    fn setup_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("open in-memory db");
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
        .expect("create transcription_history table");
        conn
    }

    fn insert_entry(conn: &Connection, timestamp: i64, text: &str, post_processed: Option<&str>) {
        conn.execute(
            "INSERT INTO transcription_history (
                file_name,
                timestamp,
                saved,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                post_process_requested
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                format!("voice-{}.wav", timestamp),
                timestamp,
                false,
                format!("Recording {}", timestamp),
                text,
                post_processed,
                Option::<String>::None,
                false,
            ],
        )
        .expect("insert history entry");
    }

    fn user_version(conn: &Connection) -> i32 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read user_version")
    }

    #[test]
    fn migrating_adds_columns_without_raising_the_version() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        HistoryManager::apply_migrations(&mut conn).expect("migrate");
        for column in ADDED_COLUMNS {
            assert!(HistoryManager::has_column(&conn, column).expect("read table info"));
        }
        assert_eq!(user_version(&conn), MIGRATIONS.len() as i32);

        // L'ouvrir de nouveau ne change rien.
        HistoryManager::apply_migrations(&mut conn).expect("migrate again");
        assert_eq!(user_version(&conn), MIGRATIONS.len() as i32);
    }

    #[test]
    fn a_database_from_a_newer_version_still_opens() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        HistoryManager::apply_migrations(&mut conn).expect("migrate");
        conn.execute(
            "ALTER TABLE transcription_history ADD COLUMN from_the_future TEXT",
            [],
        )
        .expect("add newer column");
        conn.pragma_update(None, "user_version", MIGRATIONS.len() as i32 + 3)
            .expect("set newer version");

        HistoryManager::apply_migrations(&mut conn).expect("open newer database");
        insert_entry(&conn, 100, "still works", None);
        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");
        assert_eq!(entry.transcription_text, "still works");
    }

    #[test]
    fn reads_the_language_and_ignores_an_unknown_source() {
        let conn = setup_conn();
        let latest = |source: &str| {
            conn.execute(
                "INSERT INTO transcription_history (file_name, timestamp, title, transcription_text, language, language_source)
                 VALUES ('a.wav', (SELECT COUNT(*) FROM transcription_history), 'a', 'hallo', 'de', ?1)",
                [source],
            )
            .expect("insert entry");
            HistoryManager::get_latest_entry_with_conn(&conn)
                .unwrap()
                .unwrap()
        };
        let entry = latest("detected");
        assert_eq!(entry.language.as_deref(), Some("de"));
        assert_eq!(entry.language_source, Some(LanguageSource::Detected));
        assert_eq!(latest("from_the_future").language_source, None);
    }

    #[test]
    fn get_latest_entry_returns_none_when_empty() {
        let conn = setup_conn();
        let entry = HistoryManager::get_latest_entry_with_conn(&conn).expect("fetch latest entry");
        assert!(entry.is_none());
    }

    #[test]
    fn get_latest_entry_returns_newest_entry() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "first", None);
        insert_entry(&conn, 200, "second", Some("processed"));

        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");

        assert_eq!(entry.timestamp, 200);
        assert_eq!(entry.transcription_text, "second");
        assert_eq!(entry.post_processed_text.as_deref(), Some("processed"));
    }

    #[test]
    fn get_latest_completed_entry_skips_empty_entries() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "completed", None);
        insert_entry(&conn, 200, "", None);

        let entry = HistoryManager::get_latest_completed_entry_with_conn(&conn)
            .expect("fetch latest completed entry")
            .expect("completed entry exists");

        assert_eq!(entry.timestamp, 100);
        assert_eq!(entry.transcription_text, "completed");
    }

    #[test]
    fn get_latest_completed_entry_skips_files() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "dictated", None);
        conn.execute(
            "INSERT INTO transcription_history (file_name, timestamp, saved, title, transcription_text, source_name)
             VALUES ('voice-file-1.wav', 200, 1, 'file', 'from a file', 'talk.mp3')",
            [],
        )
        .expect("insert file entry");

        let entry = HistoryManager::get_latest_completed_entry_with_conn(&conn)
            .expect("fetch latest completed entry")
            .expect("completed entry exists");

        assert_eq!(entry.transcription_text, "dictated");
    }
}
