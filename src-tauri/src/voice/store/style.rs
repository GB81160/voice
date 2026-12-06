//! Style d'écriture par famille d'apps (détectée par le nom de l'exécutable) et
//! niveau de nettoyage global.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::StoreError;

/// Une famille d'apps qui partagent un même ton.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum AppFamily {
    Email,
    Chat,
    Documents,
    Code,
    Other,
}

impl AppFamily {
    pub const ALL: [Self; 5] = [
        Self::Email,
        Self::Chat,
        Self::Documents,
        Self::Code,
        Self::Other,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Chat => "chat",
            Self::Documents => "documents",
            Self::Code => "code",
            Self::Other => "other",
        }
    }
}

/// Le degré de formalité du texte nettoyé.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum StyleTone {
    Formal,
    Neutral,
    Casual,
}

impl StyleTone {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Formal => "formal",
            Self::Neutral => "neutral",
            Self::Casual => "casual",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Formal, Self::Neutral, Self::Casual]
            .into_iter()
            .find(|t| t.as_str() == value)
    }
}

/// Jusqu'où le LLM nettoie la transcription.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum StyleCleanupLevel {
    /// Transcription brute.
    None,
    /// Hésitations, ponctuation, majuscules.
    Light,
    /// Aussi les corrections parlées et les répétitions. La valeur par défaut : le nettoyage
    /// par IA du PRD applique les corrections parlées (« non, plutôt mardi » garde mardi).
    #[default]
    Medium,
}

impl StyleCleanupLevel {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Light => "light",
            Self::Medium => "medium",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        [Self::None, Self::Light, Self::Medium]
            .into_iter()
            .find(|l| l.as_str() == value)
    }
}

/// Le ton d'une famille et les exécutables (en minuscules, sans `.exe`) qu'elle contient.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StyleFamily {
    pub family: AppFamily,
    pub tone: StyleTone,
    pub apps: Vec<String>,
}

/// Toutes les familles et le niveau de nettoyage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StyleConfig {
    pub families: Vec<StyleFamily>,
    pub cleanup_level: StyleCleanupLevel,
}

/// Les familles telles que livrées (jalon 3) : e-mail soutenu, messagerie décontractée,
/// documents et code neutres, tout le reste neutre.
#[must_use]
pub fn default_families() -> Vec<StyleFamily> {
    let family = |family, tone, apps: &[&str]| StyleFamily {
        family,
        tone,
        apps: apps.iter().map(|a| (*a).to_owned()).collect(),
    };
    vec![
        family(
            AppFamily::Email,
            StyleTone::Formal,
            // `olk` est le nouvel Outlook.
            &["outlook", "olk", "thunderbird"],
        ),
        family(
            AppFamily::Chat,
            StyleTone::Casual,
            // `ms-teams` est le nouveau Teams.
            &[
                "slack", "discord", "teams", "ms-teams", "whatsapp", "signal",
            ],
        ),
        family(
            AppFamily::Documents,
            StyleTone::Neutral,
            &["winword", "notion", "obsidian"],
        ),
        family(
            AppFamily::Code,
            StyleTone::Neutral,
            &[
                "code",
                "devenv",
                "windowsterminal",
                "powershell",
                "pwsh",
                "cmd",
            ],
        ),
        family(AppFamily::Other, StyleTone::Neutral, &[]),
    ]
}

/// `name` tel qu'enregistré : nom de fichier seul, en minuscules, sans `.exe`.
#[must_use]
pub fn normalize_exe(name: &str) -> String {
    let name = name.trim();
    let file = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let lower = file.to_lowercase();
    if let Some(stem) = lower.strip_suffix(".exe") {
        return stem.to_owned();
    }
    lower
}

/// La famille et le ton de l'app `exe_name` (toute casse, avec ou sans
/// chemin et `.exe`) ; une app inconnue ou absente est `other`.
#[must_use]
pub fn resolve_style(exe_name: Option<&str>, families: &[StyleFamily]) -> (AppFamily, StyleTone) {
    let exe = exe_name.map(normalize_exe).filter(|e| !e.is_empty());
    let other_tone = families
        .iter()
        .find(|f| f.family == AppFamily::Other)
        .map_or(StyleTone::Neutral, |f| f.tone);
    exe.and_then(|exe| {
        families
            .iter()
            .find(|f| f.family != AppFamily::Other && f.apps.contains(&exe))
    })
    .map_or((AppFamily::Other, other_tone), |f| (f.family, f.tone))
}

const CLEANUP_KEY: &str = "cleanup_level";

/// Remplit les tables de styles avec [`default_families`] au premier usage.
pub fn seed_defaults(conn: &Connection) -> Result<(), StoreError> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM style_family", [], |r| r.get(0))?;
    if count > 0 {
        return Ok(());
    }
    for family in default_families() {
        conn.execute(
            "INSERT INTO style_family (family, tone) VALUES (?1, ?2)",
            params![family.family.as_str(), family.tone.as_str()],
        )?;
        for app in &family.apps {
            conn.execute(
                "INSERT OR REPLACE INTO style_app (exe, family) VALUES (?1, ?2)",
                params![app, family.family.as_str()],
            )?;
        }
    }
    Ok(())
}

/// La configuration enregistrée. Les valeurs inconnues se relisent comme celles par défaut.
pub fn get(conn: &Connection) -> Result<StyleConfig, StoreError> {
    let defaults = default_families();
    let mut families = Vec::with_capacity(AppFamily::ALL.len());
    for default in defaults {
        let name = default.family.as_str();
        let tone = conn
            .query_row(
                "SELECT tone FROM style_family WHERE family = ?1",
                [name],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|t| StyleTone::parse(&t))
            .unwrap_or(default.tone);
        let mut stmt = conn.prepare("SELECT exe FROM style_app WHERE family = ?1 ORDER BY exe")?;
        let apps = stmt
            .query_map([name], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        families.push(StyleFamily {
            family: default.family,
            tone,
            apps,
        });
    }
    let cleanup_level = conn
        .query_row(
            "SELECT value FROM voice_setting WHERE key = ?1",
            [CLEANUP_KEY],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .and_then(|v| StyleCleanupLevel::parse(&v))
        .unwrap_or_default();
    Ok(StyleConfig {
        families,
        cleanup_level,
    })
}

pub fn set_family_tone(
    conn: &Connection,
    family: AppFamily,
    tone: StyleTone,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO style_family (family, tone) VALUES (?1, ?2)
         ON CONFLICT(family) DO UPDATE SET tone = excluded.tone",
        params![family.as_str(), tone.as_str()],
    )?;
    Ok(())
}

/// Remplace les apps de `family`. Une app listée ici quitte toute autre famille.
pub fn set_family_apps(
    conn: &mut Connection,
    family: AppFamily,
    exes: &[String],
) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM style_app WHERE family = ?1", [family.as_str()])?;
    for exe in exes
        .iter()
        .map(|e| normalize_exe(e))
        .filter(|e| !e.is_empty())
    {
        tx.execute(
            "INSERT OR REPLACE INTO style_app (exe, family) VALUES (?1, ?2)",
            params![exe, family.as_str()],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn set_cleanup_level(conn: &Connection, level: StyleCleanupLevel) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO voice_setting (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![CLEANUP_KEY, level.as_str()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::store::test_conn;

    #[test]
    fn default_apps_resolve_to_their_family() {
        let families = default_families();
        let cases = [
            ("OUTLOOK.EXE", AppFamily::Email, StyleTone::Formal),
            ("thunderbird", AppFamily::Email, StyleTone::Formal),
            ("Slack.exe", AppFamily::Chat, StyleTone::Casual),
            ("Discord", AppFamily::Chat, StyleTone::Casual),
            ("Teams", AppFamily::Chat, StyleTone::Casual),
            ("WhatsApp", AppFamily::Chat, StyleTone::Casual),
            ("Signal", AppFamily::Chat, StyleTone::Casual),
            ("WINWORD.EXE", AppFamily::Documents, StyleTone::Neutral),
            ("Notion", AppFamily::Documents, StyleTone::Neutral),
            ("Obsidian", AppFamily::Documents, StyleTone::Neutral),
            ("Code", AppFamily::Code, StyleTone::Neutral),
            ("devenv", AppFamily::Code, StyleTone::Neutral),
            ("WindowsTerminal", AppFamily::Code, StyleTone::Neutral),
            ("powershell", AppFamily::Code, StyleTone::Neutral),
            ("cmd", AppFamily::Code, StyleTone::Neutral),
            ("chrome", AppFamily::Other, StyleTone::Neutral),
        ];
        for (exe, family, tone) in cases {
            assert_eq!(resolve_style(Some(exe), &families), (family, tone), "{exe}");
        }
    }

    #[test]
    fn absent_or_empty_app_is_other() {
        let families = default_families();
        assert_eq!(
            resolve_style(None, &families),
            (AppFamily::Other, StyleTone::Neutral)
        );
        assert_eq!(
            resolve_style(Some("  "), &families),
            (AppFamily::Other, StyleTone::Neutral)
        );
    }

    #[test]
    fn other_takes_its_configured_tone() {
        let mut families = default_families();
        if let Some(other) = families.iter_mut().find(|f| f.family == AppFamily::Other) {
            other.tone = StyleTone::Casual;
            other.apps.push("chrome".to_owned());
        }
        assert_eq!(
            resolve_style(Some("chrome"), &families),
            (AppFamily::Other, StyleTone::Casual)
        );
    }

    #[test]
    fn normalizes_executable_names() {
        assert_eq!(
            normalize_exe(r"C:\Program Files\Microsoft Office\WINWORD.EXE"),
            "winword"
        );
        assert_eq!(normalize_exe(" Slack.exe "), "slack");
        assert_eq!(normalize_exe("ms-teams"), "ms-teams");
    }

    #[test]
    fn enum_names_round_trip() {
        for tone in [StyleTone::Formal, StyleTone::Neutral, StyleTone::Casual] {
            assert_eq!(StyleTone::parse(tone.as_str()), Some(tone));
        }
        for level in [
            StyleCleanupLevel::None,
            StyleCleanupLevel::Light,
            StyleCleanupLevel::Medium,
        ] {
            assert_eq!(StyleCleanupLevel::parse(level.as_str()), Some(level));
        }
    }

    #[test]
    fn stored_configuration_starts_from_the_defaults() {
        let conn = test_conn();
        let config = get(&conn).unwrap();
        assert_eq!(config.cleanup_level, StyleCleanupLevel::Medium);
        let mut expected = default_families();
        for family in &mut expected {
            family.apps.sort();
        }
        assert_eq!(config.families, expected);
    }

    #[test]
    fn stores_tone_apps_and_cleanup_level() {
        let mut conn = test_conn();
        set_family_tone(&conn, AppFamily::Chat, StyleTone::Neutral).unwrap();
        set_family_apps(
            &mut conn,
            AppFamily::Email,
            &["Slack.exe".to_owned(), "  ".to_owned(), "olk".to_owned()],
        )
        .unwrap();
        set_cleanup_level(&conn, StyleCleanupLevel::Medium).unwrap();

        let config = get(&conn).unwrap();
        assert_eq!(config.cleanup_level, StyleCleanupLevel::Medium);
        let email = &config.families[0];
        assert_eq!(email.apps, vec!["olk", "slack"]);
        let chat = &config.families[1];
        assert_eq!(chat.tone, StyleTone::Neutral);
        assert!(!chat.apps.contains(&"slack".to_owned()));
        assert_eq!(
            resolve_style(Some("slack"), &config.families),
            (AppFamily::Email, StyleTone::Formal)
        );
    }
}
