//! Statistiques de dictée. L'Historique ne garde que 30 jours : chaque dictée
//! s'ajoute donc aussi à un total cumulé par jour (`stats_daily`, dans `history.db`) que la
//! purge laisse tranquille : les totaux survivent aux entrées.

use chrono::{DateTime, Datelike, Days, Local, NaiveDate};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use specta::Type;

/// Vitesse de frappe à laquelle le temps gagné est comparé, en mots par minute.
pub const TYPING_WORDS_PER_MINUTE: f64 = 40.0;

/// Les chiffres affichés sur l'écran d'accueil.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStats {
    /// Tous les mots dictés, entrées purgées comprises.
    pub total_words: u32,
    /// Mots par minute de parole, sur les dictées dont la durée est connue.
    pub words_per_minute: u32,
    /// Minutes gagnées par rapport à une frappe à 40 mots par minute, jamais négatives.
    pub minutes_saved: u32,
    /// Jours consécutifs avec une dictée, jusqu'à aujourd'hui (ou hier quand
    /// rien n'a encore été dicté aujourd'hui).
    pub day_streak: u32,
    /// Mots dictés depuis lundi.
    pub words_this_week: u32,
}

/// Émis chaque fois que l'Historique change (entrée ajoutée, supprimée, purgée, vidée).
#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
pub struct HistoryUpdated;

/// Émis avec les nouveaux chiffres chaque fois qu'ils changent.
#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
pub struct StatsUpdated(pub VoiceStats);

/// Un jour des totaux cumulés.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayStats {
    pub day: NaiveDate,
    pub words: u64,
    /// Temps de parole des dictées dont la durée est connue.
    pub duration_ms: u64,
    /// Mots de ces dictées.
    pub timed_words: u64,
}

fn to_u32(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Mots par minute de parole, arrondis ; 0 sans temps de parole.
#[must_use]
pub fn words_per_minute(timed_words: u64, duration_ms: u64) -> u32 {
    if duration_ms == 0 {
        return 0;
    }
    to_u32((timed_words * 60_000 + duration_ms / 2) / duration_ms)
}

/// Minutes gagnées en prononçant `words` en `duration_ms` au lieu de les taper
/// à 40 mots par minute, arrondies, jamais négatives.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn minutes_saved(words: u64, duration_ms: u64) -> u32 {
    let typing = words as f64 / TYPING_WORDS_PER_MINUTE;
    let speaking = duration_ms as f64 / 60_000.0;
    let saved = (typing - speaking).max(0.0).round();
    // Dans la plage : `saved` est fini, positif ou nul et inférieur à u32::MAX mots / 40.
    saved.min(f64::from(u32::MAX)) as u32
}

/// Jours consécutifs avec une dictée, finissant aujourd'hui, ou hier quand aujourd'hui n'en a
/// pas encore (la série n'est pas rompue avant la fin de la journée).
#[must_use]
pub fn day_streak(days_with_words: &[NaiveDate], today: NaiveDate) -> u32 {
    let has = |d: NaiveDate| days_with_words.contains(&d);
    let yesterday = today.checked_sub_days(Days::new(1));
    let mut day = if has(today) {
        Some(today)
    } else {
        yesterday.filter(|&d| has(d))
    };
    let mut streak = 0;
    while let Some(d) = day.filter(|&d| has(d)) {
        streak += 1;
        day = d.checked_sub_days(Days::new(1));
    }
    streak
}

/// Le lundi qui ouvre la semaine de `today`.
#[must_use]
pub fn week_start(today: NaiveDate) -> NaiveDate {
    let back = u64::from(today.weekday().num_days_from_monday());
    today.checked_sub_days(Days::new(back)).unwrap_or(today)
}

/// Les statistiques à partir des totaux par jour.
#[must_use]
pub fn compute(days: &[DayStats], today: NaiveDate) -> VoiceStats {
    let total_words: u64 = days.iter().map(|d| d.words).sum();
    let duration_ms: u64 = days.iter().map(|d| d.duration_ms).sum();
    let timed_words: u64 = days.iter().map(|d| d.timed_words).sum();
    let monday = week_start(today);
    let words_this_week: u64 = days
        .iter()
        .filter(|d| d.day >= monday && d.day <= today)
        .map(|d| d.words)
        .sum();
    let active: Vec<NaiveDate> = days.iter().filter(|d| d.words > 0).map(|d| d.day).collect();
    VoiceStats {
        total_words: to_u32(total_words),
        words_per_minute: words_per_minute(timed_words, duration_ms),
        minutes_saved: minutes_saved(total_words, duration_ms),
        day_streak: day_streak(&active, today),
        words_this_week: to_u32(words_this_week),
    }
}

/// Le jour calendaire local d'une heure Unix en secondes.
#[must_use]
pub fn local_day(timestamp_s: i64) -> NaiveDate {
    DateTime::from_timestamp(timestamp_s, 0)
        .map_or_else(Local::now, |t| t.with_timezone(&Local))
        .date_naive()
}

/// Crée la table des totaux cumulés si besoin. Pas une migration versionnée :
/// `history.db` garde le schéma amont (voir `HistoryManager`).
pub fn ensure_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS stats_daily (
            day TEXT PRIMARY KEY,
            words INTEGER NOT NULL DEFAULT 0,
            duration_ms INTEGER NOT NULL DEFAULT 0,
            timed_words INTEGER NOT NULL DEFAULT 0
        );",
    )
}

fn day_key(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// Ajoute `words` à `day`, et `duration_ms` avec les `timed_words` qu'il couvre.
pub fn add(
    conn: &Connection,
    day: NaiveDate,
    words: u64,
    duration_ms: u64,
    timed_words: u64,
) -> rusqlite::Result<()> {
    let as_i64 = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    conn.execute(
        "INSERT INTO stats_daily (day, words, duration_ms, timed_words) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(day) DO UPDATE SET
            words = words + excluded.words,
            duration_ms = duration_ms + excluded.duration_ms,
            timed_words = timed_words + excluded.timed_words",
        params![
            day_key(day),
            as_i64(words),
            as_i64(duration_ms),
            as_i64(timed_words)
        ],
    )?;
    Ok(())
}

/// Tous les jours des totaux cumulés. Les lignes avec un jour illisible sont sautées.
pub fn load(conn: &Connection) -> rusqlite::Result<Vec<DayStats>> {
    let mut stmt =
        conn.prepare("SELECT day, words, duration_ms, timed_words FROM stats_daily ORDER BY day")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let as_u64 = |v: i64| u64::try_from(v).unwrap_or(0);
    let mut days = Vec::new();
    for row in rows {
        let (day, words, duration_ms, timed_words) = row?;
        if let Ok(day) = NaiveDate::parse_from_str(&day, "%Y-%m-%d") {
            days.push(DayStats {
                day,
                words: as_u64(words),
                duration_ms: as_u64(duration_ms),
                timed_words: as_u64(timed_words),
            });
        }
    }
    Ok(days)
}

/// Oublie tous les totaux cumulés.
pub fn clear(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM stats_daily", [])?;
    Ok(())
}

#[cfg(test)]
// `assert!(x.is_empty())` se lit mieux qu'une comparaison avec un tableau vide.
#[allow(clippy::assert_is_empty)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn day(d: NaiveDate, words: u64, duration_ms: u64, timed_words: u64) -> DayStats {
        DayStats {
            day: d,
            words,
            duration_ms,
            timed_words,
        }
    }

    #[test]
    fn words_per_minute_rounds_and_handles_no_speech() {
        assert_eq!(words_per_minute(0, 0), 0);
        assert_eq!(words_per_minute(120, 0), 0);
        assert_eq!(words_per_minute(150, 60_000), 150);
        assert_eq!(words_per_minute(100, 40_000), 150);
        assert_eq!(words_per_minute(1, 7_000), 9); // 8,57 s'arrondit au-dessus
    }

    #[test]
    fn minutes_saved_never_goes_negative() {
        assert_eq!(minutes_saved(400, 60_000), 9); // 10 min de frappe − 1 min de parole
        assert_eq!(minutes_saved(40, 120_000), 0); // plus lent que la frappe
        assert_eq!(minutes_saved(0, 0), 0);
        assert_eq!(minutes_saved(60, 0), 2); // 1,5 s'arrondit à 2
    }

    #[test]
    fn streak_counts_back_from_today_or_yesterday() {
        let today = date(2026, 12, 3);
        let days = [date(2026, 12, 1), date(2026, 12, 2), date(2026, 12, 3)];
        assert_eq!(day_streak(&days, today), 3);
        // Rien encore aujourd'hui : la série d'hier compte toujours.
        assert_eq!(day_streak(&days[..2], today), 2);
        // Dernière dictée il y a deux jours : série rompue.
        assert_eq!(day_streak(&days[..1], today), 0);
        assert_eq!(day_streak(&[], today), 0);
        // Un trou arrête le compte.
        let gap = [date(2026, 11, 29), date(2026, 12, 2), date(2026, 12, 3)];
        assert_eq!(day_streak(&gap, today), 2);
    }

    #[test]
    fn streak_crosses_month_and_year() {
        let days = [date(2026, 12, 31), date(2027, 1, 1)];
        assert_eq!(day_streak(&days, date(2027, 1, 1)), 2);
    }

    #[test]
    fn week_starts_on_monday() {
        // Le 3 décembre 2026 est un jeudi.
        assert_eq!(week_start(date(2026, 12, 3)), date(2026, 11, 30));
        assert_eq!(week_start(date(2026, 11, 30)), date(2026, 11, 30));
        assert_eq!(week_start(date(2026, 12, 6)), date(2026, 11, 30));
    }

    #[test]
    fn computes_every_figure() {
        let today = date(2026, 12, 3);
        let days = [
            day(date(2026, 11, 20), 1000, 0, 0),
            day(date(2026, 11, 29), 200, 60_000, 150),
            day(date(2026, 12, 2), 300, 120_000, 300),
            day(date(2026, 12, 3), 100, 30_000, 100),
            day(date(2026, 12, 1), 0, 0, 0),
        ];
        let stats = compute(&days, today);
        assert_eq!(
            stats,
            VoiceStats {
                total_words: 1600,
                // 550 mots en 3,5 minutes.
                words_per_minute: 157,
                // 1600 / 40 = 40 minutes de frappe − 3,5 de parole.
                minutes_saved: 37,
                day_streak: 2,
                words_this_week: 400,
            }
        );
        assert_eq!(compute(&[], today), VoiceStats::default());
    }

    #[test]
    fn running_totals_add_up_and_clear() {
        let conn = Connection::open_in_memory().unwrap();
        ensure_table(&conn).unwrap();
        ensure_table(&conn).unwrap();
        let d = date(2026, 12, 3);
        add(&conn, d, 10, 0, 0).unwrap();
        add(&conn, d, 5, 3_000, 5).unwrap();
        add(&conn, date(2026, 12, 2), 7, 0, 0).unwrap();
        let days = load(&conn).unwrap();
        assert_eq!(
            days,
            vec![day(date(2026, 12, 2), 7, 0, 0), day(d, 15, 3_000, 5)]
        );
        clear(&conn).unwrap();
        assert!(load(&conn).unwrap().is_empty());
    }

    #[test]
    fn local_day_of_a_timestamp() {
        let now = Local::now();
        assert_eq!(local_day(now.timestamp()), now.date_naive());
    }
}
