//! Réunions (jalon 5) : une ligne par réunion, ses segments transcrits et
//! son résumé. Gardées jusqu'à ce que l'utilisateur les supprime : la purge à 30 jours ne
//! concerne que l'Historique, dans `history.db`.
//!
//! Le fichier FLAC lui-même est géré par `voice::meeting` ; ce module ne fait
//! qu'enregistrer son chemin.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::StoreError;

/// Titre le plus long accepté, en caractères.
pub const TITLE_MAX_CHARS: usize = 200;

/// Où en est le résumé d'une réunion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum SummaryState {
    None,
    Pending,
    Ready,
    Failed,
}

impl SummaryState {
    fn as_sql(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    fn from_sql(value: &str) -> Self {
        match value {
            "pending" => Self::Pending,
            "ready" => Self::Ready,
            "failed" => Self::Failed,
            _ => Self::None,
        }
    }
}

/// Une réunion telle que listée.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingInfo {
    pub id: i64,
    pub title: String,
    /// Millisecondes Unix.
    pub started_at: i64,
    /// 0 tant qu'elle est en cours.
    pub duration_ms: i64,
    pub active: bool,
    /// Le fichier FLAC existe encore.
    pub has_audio: bool,
    /// Chemin absolu du fichier FLAC, quand il existe.
    pub audio_path: Option<String>,
    pub summary_state: SummaryState,
    pub segment_count: i64,
}

/// Un bloc transcrit, daté depuis le début de la réunion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingSegment {
    pub id: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// Une réunion avec sa transcription et son résumé.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingDetail {
    pub meeting: MeetingInfo,
    pub segments: Vec<MeetingSegment>,
    pub summary: Option<String>,
}

const SELECT_INFO: &str = "SELECT m.id, m.title, m.started_at, m.duration_ms, m.ended,
        m.audio_path, m.summary_state,
        (SELECT COUNT(*) FROM meeting_segment s WHERE s.meeting_id = m.id)
    FROM meeting m";

fn info_from_row(row: &Row<'_>) -> rusqlite::Result<MeetingInfo> {
    let ended: bool = row.get(4)?;
    let audio_path: Option<String> = row.get(5)?;
    // Le fichier a pu être supprimé hors de Voice : seul un fichier qui est
    // encore là compte.
    let audio_path = audio_path.filter(|path| Path::new(path).is_file());
    let state: String = row.get(6)?;
    Ok(MeetingInfo {
        id: row.get(0)?,
        title: row.get(1)?,
        started_at: row.get(2)?,
        duration_ms: row.get(3)?,
        active: !ended,
        has_audio: audio_path.is_some(),
        audio_path,
        summary_state: SummaryState::from_sql(&state),
        segment_count: row.get(7)?,
    })
}

fn segment_from_row(row: &Row<'_>) -> rusqlite::Result<MeetingSegment> {
    Ok(MeetingSegment {
        id: row.get(0)?,
        start_ms: row.get(1)?,
        end_ms: row.get(2)?,
        text: row.get(3)?,
    })
}

/// Nettoie les espaces de `title` et vérifie qu'il est utilisable.
fn clean_title(title: &str) -> Result<String, StoreError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(StoreError::EmptyTitle);
    }
    Ok(title.chars().take(TITLE_MAX_CHARS).collect())
}

/// Enregistre une réunion qui démarre maintenant ; `audio_path` est l'endroit où va son FLAC.
pub fn create(
    conn: &Connection,
    title: &str,
    started_at: i64,
    audio_path: Option<&str>,
) -> Result<MeetingInfo, StoreError> {
    let title = clean_title(title)?;
    conn.execute(
        "INSERT INTO meeting (title, started_at, audio_path) VALUES (?1, ?2, ?3)",
        params![title, started_at, audio_path],
    )?;
    get(conn, conn.last_insert_rowid())
}

/// Indique où se trouve le fichier FLAC de la réunion (connu une fois que la ligne a son id).
pub fn set_audio_path(conn: &Connection, id: i64, path: Option<&str>) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE meeting SET audio_path = ?2 WHERE id = ?1",
        params![id, path],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

/// Marque la réunion comme terminée, d'une durée de `duration_ms`.
pub fn finish(conn: &Connection, id: i64, duration_ms: i64) -> Result<MeetingInfo, StoreError> {
    let changed = conn.execute(
        "UPDATE meeting SET ended = 1, duration_ms = ?2 WHERE id = ?1",
        params![id, duration_ms.max(0)],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    get(conn, id)
}

/// Ferme les réunions laissées en cours par un Voice qui ne s'est pas arrêté proprement
/// (leur durée devient la fin de leur dernier segment) et passe en échec les
/// résumés qu'il a laissés en attente. Renvoie le nombre de réunions qu'il a fermées.
pub fn close_orphans(conn: &Connection) -> Result<usize, StoreError> {
    let closed = conn.execute(
        "UPDATE meeting SET ended = 1, duration_ms = COALESCE(
            (SELECT MAX(end_ms) FROM meeting_segment s WHERE s.meeting_id = meeting.id), 0)
         WHERE ended = 0",
        [],
    )?;
    conn.execute(
        "UPDATE meeting SET summary_state = 'failed' WHERE summary_state = 'pending'",
        [],
    )?;
    Ok(closed)
}

pub fn get(conn: &Connection, id: i64) -> Result<MeetingInfo, StoreError> {
    conn.query_row(
        &format!("{SELECT_INFO} WHERE m.id = ?1"),
        [id],
        info_from_row,
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

/// Toutes les réunions, la plus récente d'abord.
pub fn list(conn: &Connection) -> Result<Vec<MeetingInfo>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT_INFO} ORDER BY m.started_at DESC, m.id DESC"
    ))?;
    let rows = stmt.query_map([], info_from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Les segments de la réunion dans l'ordre chronologique.
pub fn segments(conn: &Connection, id: i64) -> Result<Vec<MeetingSegment>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, start_ms, end_ms, text FROM meeting_segment
         WHERE meeting_id = ?1 ORDER BY start_ms, id",
    )?;
    let rows = stmt.query_map([id], segment_from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn detail(conn: &Connection, id: i64) -> Result<MeetingDetail, StoreError> {
    let meeting = get(conn, id)?;
    let segments = segments(conn, id)?;
    let summary: Option<String> =
        conn.query_row("SELECT summary FROM meeting WHERE id = ?1", [id], |row| {
            row.get(0)
        })?;
    Ok(MeetingDetail {
        meeting,
        segments,
        summary,
    })
}

/// Ajoute un bloc transcrit.
pub fn add_segment(
    conn: &Connection,
    meeting_id: i64,
    start_ms: i64,
    end_ms: i64,
    text: &str,
) -> Result<MeetingSegment, StoreError> {
    conn.execute(
        "INSERT INTO meeting_segment (meeting_id, start_ms, end_ms, text) VALUES (?1, ?2, ?3, ?4)",
        params![meeting_id, start_ms, end_ms, text],
    )?;
    Ok(MeetingSegment {
        id: conn.last_insert_rowid(),
        start_ms,
        end_ms,
        text: text.to_owned(),
    })
}

pub fn rename(conn: &Connection, id: i64, title: &str) -> Result<(), StoreError> {
    let title = clean_title(title)?;
    let changed = conn.execute(
        "UPDATE meeting SET title = ?2 WHERE id = ?1",
        params![id, title],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

pub fn set_summary_state(
    conn: &Connection,
    id: i64,
    state: SummaryState,
) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE meeting SET summary_state = ?2 WHERE id = ?1",
        params![id, state.as_sql()],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

/// Enregistre le résumé (état `ready`).
pub fn set_summary(conn: &Connection, id: i64, summary: &str) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE meeting SET summary = ?2, summary_state = 'ready' WHERE id = ?1",
        params![id, summary],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

/// Le chemin FLAC enregistré, que le fichier existe encore ou non.
pub fn audio_path(conn: &Connection, id: i64) -> Result<Option<String>, StoreError> {
    conn.query_row(
        "SELECT audio_path FROM meeting WHERE id = ?1",
        [id],
        |row| row.get(0),
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

/// Oublie le fichier FLAC (l'appelant le supprime) ; renvoie son ancien chemin.
pub fn clear_audio(conn: &Connection, id: i64) -> Result<Option<String>, StoreError> {
    let path = audio_path(conn, id)?;
    conn.execute("UPDATE meeting SET audio_path = NULL WHERE id = ?1", [id])?;
    Ok(path)
}

/// Supprime la réunion, ses segments et son résumé ; renvoie le chemin FLAC
/// que l'appelant doit supprimer.
pub fn delete(conn: &Connection, id: i64) -> Result<Option<String>, StoreError> {
    let path = audio_path(conn, id)?;
    conn.execute("DELETE FROM meeting_segment WHERE meeting_id = ?1", [id])?;
    conn.execute("DELETE FROM meeting WHERE id = ?1", [id])?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::store::test_conn;

    #[test]
    fn create_list_and_finish() {
        let conn = test_conn();
        let first = create(&conn, "  Point hebdo ", 1_000, None).unwrap();
        assert_eq!(first.title, "Point hebdo");
        assert!(first.active);
        assert_eq!(first.duration_ms, 0);
        assert_eq!(first.summary_state, SummaryState::None);
        let second = create(&conn, "Client", 2_000, None).unwrap();

        let listed = list(&conn).unwrap();
        assert_eq!(
            listed.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![second.id, first.id]
        );

        let done = finish(&conn, first.id, 65_000).unwrap();
        assert!(!done.active);
        assert_eq!(done.duration_ms, 65_000);
    }

    #[test]
    fn empty_titles_are_refused() {
        let conn = test_conn();
        assert!(matches!(
            create(&conn, "  ", 0, None),
            Err(StoreError::EmptyTitle)
        ));
        let meeting = create(&conn, "A", 0, None).unwrap();
        assert!(matches!(
            rename(&conn, meeting.id, ""),
            Err(StoreError::EmptyTitle)
        ));
        rename(&conn, meeting.id, "B").unwrap();
        assert_eq!(get(&conn, meeting.id).unwrap().title, "B");
        assert!(matches!(rename(&conn, 999, "C"), Err(StoreError::NotFound)));
    }

    #[test]
    fn segments_come_back_in_time_order() {
        let conn = test_conn();
        let meeting = create(&conn, "R", 0, None).unwrap();
        add_segment(&conn, meeting.id, 29_000, 59_000, "deux").unwrap();
        add_segment(&conn, meeting.id, 0, 30_000, "un").unwrap();
        let detail = detail(&conn, meeting.id).unwrap();
        assert_eq!(detail.meeting.segment_count, 2);
        assert_eq!(
            detail
                .segments
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>(),
            vec!["un", "deux"]
        );
        assert_eq!(detail.summary, None);
    }

    #[test]
    fn summary_is_saved_with_its_state() {
        let conn = test_conn();
        let meeting = create(&conn, "R", 0, None).unwrap();
        set_summary_state(&conn, meeting.id, SummaryState::Pending).unwrap();
        assert_eq!(
            get(&conn, meeting.id).unwrap().summary_state,
            SummaryState::Pending
        );
        set_summary(&conn, meeting.id, "Décisions : aucune").unwrap();
        let detail = detail(&conn, meeting.id).unwrap();
        assert_eq!(detail.meeting.summary_state, SummaryState::Ready);
        assert_eq!(detail.summary.as_deref(), Some("Décisions : aucune"));
    }

    #[test]
    fn audio_counts_only_when_the_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("1.flac");
        let conn = test_conn();
        let path = file.to_string_lossy().into_owned();
        let meeting = create(&conn, "R", 0, Some(&path)).unwrap();
        assert!(!meeting.has_audio);
        assert_eq!(meeting.audio_path, None);

        std::fs::write(&file, b"fLaC").unwrap();
        let meeting = get(&conn, meeting.id).unwrap();
        assert!(meeting.has_audio);
        assert_eq!(meeting.audio_path.as_deref(), Some(path.as_str()));

        assert_eq!(
            clear_audio(&conn, meeting.id).unwrap().as_deref(),
            Some(path.as_str())
        );
        assert!(!get(&conn, meeting.id).unwrap().has_audio);
    }

    #[test]
    fn delete_removes_the_meeting_and_its_segments() {
        let conn = test_conn();
        let kept = create(&conn, "Gardée", 0, None).unwrap();
        let gone = create(&conn, "Effacée", 1, Some("C:/x/2.flac")).unwrap();
        add_segment(&conn, kept.id, 0, 30_000, "a").unwrap();
        add_segment(&conn, gone.id, 0, 30_000, "b").unwrap();
        set_summary(&conn, gone.id, "résumé").unwrap();

        assert_eq!(
            delete(&conn, gone.id).unwrap().as_deref(),
            Some("C:/x/2.flac")
        );
        assert!(matches!(get(&conn, gone.id), Err(StoreError::NotFound)));
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM meeting_segment WHERE meeting_id = ?1",
                [gone.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
        assert_eq!(segments(&conn, kept.id).unwrap().len(), 1);
        assert!(matches!(delete(&conn, gone.id), Err(StoreError::NotFound)));
    }

    #[test]
    fn orphans_are_closed_at_their_last_segment() {
        let conn = test_conn();
        let orphan = create(&conn, "Interrompue", 0, None).unwrap();
        add_segment(&conn, orphan.id, 0, 30_000, "a").unwrap();
        add_segment(&conn, orphan.id, 29_000, 42_000, "b").unwrap();
        set_summary_state(&conn, orphan.id, SummaryState::Pending).unwrap();
        let empty = create(&conn, "Vide", 0, None).unwrap();

        assert_eq!(close_orphans(&conn).unwrap(), 2);
        let orphan = get(&conn, orphan.id).unwrap();
        assert!(!orphan.active);
        assert_eq!(orphan.duration_ms, 42_000);
        assert_eq!(orphan.summary_state, SummaryState::Failed);
        assert_eq!(get(&conn, empty.id).unwrap().duration_ms, 0);
        assert_eq!(close_orphans(&conn).unwrap(), 0);
    }
}
