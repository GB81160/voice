//! Textes construits à partir d'une réunion : son titre par défaut, les horodatages, la
//! transcription confiée au résumé et l'export Markdown.

use std::fmt::Write as _;

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};

use crate::voice::store::meetings::{MeetingDetail, MeetingSegment};

const MONTHS: [&str; 12] = [
    "janvier",
    "février",
    "mars",
    "avril",
    "mai",
    "juin",
    "juillet",
    "août",
    "septembre",
    "octobre",
    "novembre",
    "décembre",
];

fn month_name(month: u32) -> &'static str {
    MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("")
}

/// « 4 décembre à 14 h 30 ».
fn day_and_time<Tz: TimeZone>(at: &DateTime<Tz>) -> String {
    format!(
        "{} {} à {} h {:02}",
        at.day(),
        month_name(at.month()),
        at.hour(),
        at.minute()
    )
}

/// « 4 décembre 2026 à 14 h 30 ».
fn long_date<Tz: TimeZone>(at: &DateTime<Tz>) -> String {
    format!(
        "{} {} {} à {} h {:02}",
        at.day(),
        month_name(at.month()),
        at.year(),
        at.hour(),
        at.minute()
    )
}

/// « Réunion du 4 décembre à 14 h 30 ».
#[must_use]
pub fn default_title<Tz: TimeZone>(at: &DateTime<Tz>) -> String {
    format!("Réunion du {}", day_and_time(at))
}

/// Heure locale de millisecondes Unix (l'epoch hors plage).
#[must_use]
pub fn local_time(unix_ms: i64) -> DateTime<Local> {
    Local
        .timestamp_millis_opt(unix_ms)
        .earliest()
        .unwrap_or_else(|| DateTime::<Local>::from(DateTime::UNIX_EPOCH))
}

/// `[mm:ss]`, ou `[h:mm:ss]` à partir d'une heure.
#[must_use]
pub fn timestamp(ms: i64) -> String {
    let total = ms.max(0) / 1000;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("[{hours}:{minutes:02}:{seconds:02}]")
    } else {
        format!("[{minutes:02}:{seconds:02}]")
    }
}

/// « 45 s », « 12 min », « 1 h 05 min ».
#[must_use]
pub fn duration(ms: i64) -> String {
    let total = ms.max(0) / 1000;
    if total < 60 {
        return format!("{total} s");
    }
    let (hours, minutes) = (total / 3600, total / 60 % 60);
    if hours > 0 {
        format!("{hours} h {minutes:02} min")
    } else {
        format!("{minutes} min")
    }
}

/// La transcription confiée au résumé : une ligne par segment, dans l'ordre,
/// préfixée par son horodatage. Les segments vides sont écartés.
#[must_use]
pub fn transcript(segments: &[MeetingSegment]) -> String {
    segments
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .map(|s| format!("{} {}", timestamp(s.start_ms), s.text.trim()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `text` avec ses titres Markdown abaissés pour que le plus haut soit au
/// niveau `level` (le « ## Décisions » du résumé devient « ### Décisions » sous
/// « ## Résumé »). Les titres déjà assez profonds restent tels quels.
#[must_use]
pub fn nest_headings(text: &str, level: usize) -> String {
    let depth = |line: &str| {
        let hashes = line.chars().take_while(|&c| c == '#').count();
        (hashes > 0 && line[hashes..].starts_with(' ')).then_some(hashes)
    };
    let Some(top) = text.lines().filter_map(depth).min() else {
        return text.to_owned();
    };
    let shift = level.saturating_sub(top);
    text.lines()
        .map(|line| match depth(line) {
            Some(_) if shift > 0 => format!("{}{line}", "#".repeat(shift)),
            _ => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// L'export Markdown : titre, date, durée, résumé, puis la transcription
/// horodatée. `started` est l'heure locale de début de la réunion.
#[must_use]
pub fn markdown<Tz: TimeZone>(detail: &MeetingDetail, started: &DateTime<Tz>) -> String {
    let meeting = &detail.meeting;
    let mut out = format!(
        "# {}\n\n- Date : {}\n- Durée : {}\n\n## Résumé\n\n",
        meeting.title.trim(),
        long_date(started),
        duration(meeting.duration_ms)
    );
    match detail.summary.as_deref().map(str::trim) {
        Some(summary) if !summary.is_empty() => out.push_str(&nest_headings(summary, 3)),
        _ => out.push_str("_Pas de résumé._"),
    }
    out.push_str("\n\n## Transcription\n");
    let mut any = false;
    for segment in &detail.segments {
        let text = segment.text.trim();
        if text.is_empty() {
            continue;
        }
        any = true;
        let _ = write!(out, "\n**{}** {}\n", timestamp(segment.start_ms), text);
    }
    if !any {
        out.push_str("\n_Aucune transcription._\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::store::meetings::{MeetingInfo, SummaryState};
    use chrono::FixedOffset;

    fn paris(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<FixedOffset> {
        FixedOffset::east_opt(3600)
            .unwrap()
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .unwrap()
    }

    fn segment(start_ms: i64, text: &str) -> MeetingSegment {
        MeetingSegment {
            id: start_ms,
            start_ms,
            end_ms: start_ms + 30_000,
            text: text.to_owned(),
        }
    }

    #[test]
    fn default_title_is_french() {
        assert_eq!(
            default_title(&paris(2026, 12, 4, 14, 30)),
            "Réunion du 4 décembre à 14 h 30"
        );
        assert_eq!(
            default_title(&paris(2026, 8, 1, 9, 5)),
            "Réunion du 1 août à 9 h 05"
        );
    }

    #[test]
    fn timestamps_switch_to_hours_after_one_hour() {
        assert_eq!(timestamp(0), "[00:00]");
        assert_eq!(timestamp(29_999), "[00:29]");
        assert_eq!(timestamp(59 * 60_000 + 59_000), "[59:59]");
        assert_eq!(timestamp(3_600_000), "[1:00:00]");
        assert_eq!(timestamp(3_600_000 + 61_000), "[1:01:01]");
        assert_eq!(timestamp(-5), "[00:00]");
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(45_000), "45 s");
        assert_eq!(duration(12 * 60_000 + 5_000), "12 min");
        assert_eq!(duration(3_600_000 + 5 * 60_000), "1 h 05 min");
    }

    #[test]
    fn transcript_has_one_timed_line_per_segment() {
        let segments = [
            segment(0, " Bonjour à tous. "),
            segment(29_000, ""),
            segment(3_600_000, "On conclut."),
        ];
        assert_eq!(
            transcript(&segments),
            "[00:00] Bonjour à tous.\n[1:00:00] On conclut."
        );
    }

    #[test]
    fn markdown_export_has_title_date_summary_and_transcription() {
        let detail = MeetingDetail {
            meeting: MeetingInfo {
                id: 1,
                title: "Point client".into(),
                started_at: 0,
                duration_ms: 62 * 60_000,
                active: false,
                has_audio: true,
                audio_path: None,
                summary_state: SummaryState::Ready,
                segment_count: 2,
            },
            segments: vec![
                segment(0, "Bonjour."),
                segment(29_000, "On valide la maquette."),
            ],
            summary: Some("## Décisions\n\n- Maquette validée.".into()),
        };
        assert_eq!(
            markdown(&detail, &paris(2026, 12, 4, 14, 30)),
            "# Point client\n\n\
             - Date : 4 décembre 2026 à 14 h 30\n\
             - Durée : 1 h 02 min\n\n\
             ## Résumé\n\n\
             ### Décisions\n\n- Maquette validée.\n\n\
             ## Transcription\n\n\
             **[00:00]** Bonjour.\n\n\
             **[00:29]** On valide la maquette.\n"
        );
    }

    #[test]
    fn summary_headings_go_under_the_summary() {
        assert_eq!(
            nest_headings("## Décisions\n- A\n\n## Actions\n#hashtag\n### Détail", 3),
            "### Décisions\n- A\n\n### Actions\n#hashtag\n#### Détail"
        );
        assert_eq!(nest_headings("# Titre\n## Sous", 3), "### Titre\n#### Sous");
        assert_eq!(nest_headings("### Déjà\ntexte", 3), "### Déjà\ntexte");
        assert_eq!(nest_headings("Pas de titre.", 3), "Pas de titre.");
    }

    #[test]
    fn markdown_export_without_summary_or_segments() {
        let detail = MeetingDetail {
            meeting: MeetingInfo {
                id: 2,
                title: "Vide".into(),
                started_at: 0,
                duration_ms: 3_000,
                active: false,
                has_audio: false,
                audio_path: None,
                summary_state: SummaryState::None,
                segment_count: 0,
            },
            segments: vec![],
            summary: None,
        };
        let text = markdown(&detail, &paris(2026, 1, 2, 8, 0));
        assert!(text.contains("- Date : 2 janvier 2026 à 8 h 00\n"));
        assert!(text.contains("## Résumé\n\n_Pas de résumé._\n"));
        assert!(text.ends_with("## Transcription\n\n_Aucune transcription._\n"));
    }
}
