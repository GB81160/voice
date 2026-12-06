//! Snippets : un déclencheur parlé remplacé par un texte enregistré avant le LLM.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::csv;
use super::matching::{match_key, replace_all, Replacement, Rule};
use super::{now_ms, ImportReport, StoreError};

/// Expansion la plus longue acceptée, en caractères.
pub const MAX_EXPANSION_CHARS: usize = 4000;

/// Un déclencheur parlé et le texte en lequel il se développe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Snippet {
    pub id: i64,
    pub trigger: String,
    pub expansion: String,
    /// Heure Unix en millisecondes.
    pub created_at: i64,
}

/// Remplace chaque déclencheur parlé de `snippets` dans `text` par son expansion :
/// insensible à la casse et aux accents, mots entiers seulement, ponctuation collée au
/// déclencheur gardée, déclencheur le plus long d'abord quand deux se chevauchent.
#[must_use]
/// Une expansion sur plusieurs lignes va dans son propre paragraphe (voir [`Protected::restore`]).
pub fn apply_snippets(text: &str, snippets: &[Snippet]) -> String {
    let protected = protect_snippets(text, snippets);
    protected.fill(&protected.text)
}

/// Caractères ouvrant et fermant d'un marqueur de snippet (`⟦1⟧`) : aucun caractère de mot
/// autour du nombre, pour que ni le dictionnaire ni un modèle
/// ne les prennent pour du texte.
const MARKER_OPEN: char = '⟦';
const MARKER_CLOSE: char = '⟧';

/// Le marqueur qui représente le snippet d'index `index` pendant que le LLM nettoie la
/// dictée.
#[must_use]
pub fn marker(index: usize) -> String {
    format!("{MARKER_OPEN}{}{MARKER_CLOSE}", index + 1)
}

/// Une dictée dont les déclencheurs de snippets sont remplacés par des marqueurs, pour que le
/// nettoyage par le LLM ne puisse jamais réécrire un texte enregistré (une adresse, une signature, un lien).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Protected {
    /// La dictée avec des marqueurs à la place des déclencheurs.
    pub text: String,
    /// Chaque marqueur utilisé et l'expansion qu'il représente.
    expansions: Vec<(String, String)>,
}

impl Protected {
    /// Indique si au moins un déclencheur a été trouvé.
    #[must_use]
    pub fn has_snippets(&self) -> bool {
        !self.expansions.is_empty()
    }

    /// Indique si le texte ne contient que des marqueurs et de la ponctuation : rien
    /// à nettoyer pour le LLM.
    #[must_use]
    pub fn only_snippets(&self) -> bool {
        let mut rest = self.text.clone();
        for (marker, _) in &self.expansions {
            rest = rest.replace(marker.as_str(), " ");
        }
        !rest.chars().any(char::is_alphanumeric)
    }

    /// Remet les expansions dans `cleaned`, la version de
    /// [`Protected::text`] produite par le LLM. `None` quand le modèle a perdu, répété ou
    /// inventé un marqueur : le nettoyage n'est alors pas fiable.
    #[must_use]
    pub fn restore(&self, cleaned: &str) -> Option<String> {
        let mut expected = 0;
        for (marker, _) in &self.expansions {
            let count = self.text.matches(marker.as_str()).count();
            if cleaned.matches(marker.as_str()).count() != count {
                return None;
            }
            expected += count;
        }
        // Un marqueur inventé par le modèle, ou un marqueur cassé.
        if cleaned.matches(MARKER_OPEN).count() != expected
            || cleaned.matches(MARKER_CLOSE).count() != expected
        {
            return None;
        }
        Some(self.fill(cleaned))
    }

    /// Remplace les marqueurs de `text` par leurs expansions. Une expansion
    /// sur plusieurs lignes (une signature) va dans son propre paragraphe, et la ponctuation
    /// qui la suit immédiatement retourne à la phrase précédente.
    fn fill(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (marker, expansion) in &self.expansions {
            out = if expansion.contains('\n') {
                place_block(&out, marker, expansion)
            } else {
                out.replace(marker.as_str(), expansion)
            };
        }
        out
    }
}

/// Met `block` à la place de chaque `marker` de `text`, comme paragraphe à part.
fn place_block(text: &str, marker: &str, block: &str) -> String {
    let is_end_mark = |c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '…');
    let mut out = String::with_capacity(text.len() + block.len());
    let mut rest = text;
    while let Some(pos) = rest.find(marker) {
        out.push_str(&rest[..pos]);
        let mut after = &rest[pos + marker.len()..];
        let moved: String = after.chars().take_while(|&c| is_end_mark(c)).collect();
        after = &after[moved.len()..];
        out.truncate(out.trim_end().len());
        if !out.is_empty() {
            if !out.ends_with(is_end_mark) {
                out.push_str(&moved);
            }
            out.push_str("\n\n");
        }
        out.push_str(block);
        let next = after.trim_start_matches([' ', '\t']);
        if next.starts_with(|c: char| !c.is_whitespace()) {
            out.push_str("\n\n");
            after = next;
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Remplace chaque déclencheur parlé de `snippets` dans `text` par un marqueur, avec
/// les mêmes règles de correspondance que [`apply_snippets`].
#[must_use]
pub fn protect_snippets(text: &str, snippets: &[Snippet]) -> Protected {
    let markers: Vec<String> = (0..snippets.len()).map(marker).collect();
    let rules: Vec<Rule<'_>> = snippets
        .iter()
        .zip(&markers)
        .filter_map(|(s, m)| Rule::new(&s.trigger, Replacement::Verbatim(m)))
        .collect();
    let replaced = replace_all(text, &rules);
    let expansions = snippets
        .iter()
        .zip(markers)
        .filter(|(_, m)| replaced.contains(m.as_str()))
        .map(|(s, m)| (m, s.expansion.clone()))
        .collect();
    Protected {
        text: replaced,
        expansions,
    }
}

/// Un déclencheur et une expansion, nettoyés des espaces et vérifiés.
fn validate(trigger: &str, expansion: &str) -> Result<(String, String), StoreError> {
    let trigger = trigger.trim();
    if match_key(trigger).is_empty() {
        return Err(StoreError::EmptyTrigger);
    }
    if expansion.trim().is_empty() {
        return Err(StoreError::EmptyExpansion);
    }
    if expansion.chars().count() > MAX_EXPANSION_CHARS {
        return Err(StoreError::ExpansionTooLong(MAX_EXPANSION_CHARS));
    }
    Ok((trigger.to_owned(), expansion.to_owned()))
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Snippet> {
    Ok(Snippet {
        id: row.get(0)?,
        trigger: row.get(1)?,
        expansion: row.get(2)?,
        created_at: row.get(3)?,
    })
}

/// Tous les snippets, les plus anciens d'abord.
pub fn list(conn: &Connection) -> Result<Vec<Snippet>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT id, trigger, expansion, created_at FROM snippet ORDER BY id")?;
    let rows = stmt.query_map([], map_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Le snippet dont le déclencheur a le même sens que `trigger`, autre que `except`.
fn find_same_trigger(
    conn: &Connection,
    trigger: &str,
    except: Option<i64>,
) -> Result<Option<Snippet>, StoreError> {
    let key = match_key(trigger);
    Ok(list(conn)?
        .into_iter()
        .find(|s| Some(s.id) != except && match_key(&s.trigger) == key))
}

pub fn add(conn: &Connection, trigger: &str, expansion: &str) -> Result<Snippet, StoreError> {
    let (trigger, expansion) = validate(trigger, expansion)?;
    if find_same_trigger(conn, &trigger, None)?.is_some() {
        return Err(StoreError::DuplicateTrigger);
    }
    let created_at = now_ms();
    conn.execute(
        "INSERT INTO snippet (trigger, expansion, created_at) VALUES (?1, ?2, ?3)",
        params![trigger, expansion, created_at],
    )?;
    Ok(Snippet {
        id: conn.last_insert_rowid(),
        trigger,
        expansion,
        created_at,
    })
}

pub fn update(
    conn: &Connection,
    id: i64,
    trigger: &str,
    expansion: &str,
) -> Result<Snippet, StoreError> {
    let (trigger, expansion) = validate(trigger, expansion)?;
    if find_same_trigger(conn, &trigger, Some(id))?.is_some() {
        return Err(StoreError::DuplicateTrigger);
    }
    let changed = conn.execute(
        "UPDATE snippet SET trigger = ?1, expansion = ?2 WHERE id = ?3",
        params![trigger, expansion, id],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    conn.query_row(
        "SELECT id, trigger, expansion, created_at FROM snippet WHERE id = ?1",
        [id],
        map_row,
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

pub fn delete(conn: &Connection, ids: &[i64]) -> Result<usize, StoreError> {
    let mut deleted = 0;
    for id in ids {
        deleted += conn.execute("DELETE FROM snippet WHERE id = ?1", [id])?;
    }
    Ok(deleted)
}

/// En-tête écrit à l'export et sauté à l'import.
const CSV_HEADER: [&str; 2] = ["declencheur", "texte"];

/// Importe des lignes `declencheur;texte` : un nouveau déclencheur est ajouté, un déclencheur connu reçoit
/// le texte importé, une ligne invalide est sautée.
pub fn import_csv(conn: &Connection, content: &str) -> Result<ImportReport, StoreError> {
    let rows = csv::parse(content)?;
    let mut report = ImportReport::default();
    for (index, row) in rows.iter().enumerate() {
        if index == 0 && csv::is_header(row, &CSV_HEADER) {
            continue;
        }
        let (Some(trigger), Some(expansion)) = (row.first(), row.get(1)) else {
            report.skipped += 1;
            continue;
        };
        let Ok((trigger, expansion)) = validate(trigger, expansion) else {
            report.skipped += 1;
            continue;
        };
        match find_same_trigger(conn, &trigger, None)? {
            Some(existing) if existing.expansion == expansion => report.skipped += 1,
            Some(existing) => {
                update(conn, existing.id, &trigger, &expansion)?;
                report.updated += 1;
            }
            None => {
                add(conn, &trigger, &expansion)?;
                report.added += 1;
            }
        }
    }
    Ok(report)
}

pub fn export_csv(conn: &Connection) -> Result<String, StoreError> {
    let mut rows = vec![CSV_HEADER.iter().map(ToString::to_string).collect()];
    rows.extend(
        list(conn)?
            .into_iter()
            .map(|s| vec![s.trigger, s.expansion]),
    );
    Ok(csv::write(&rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::store::test_conn;

    fn snippet(trigger: &str, expansion: &str) -> Snippet {
        Snippet {
            id: 0,
            trigger: trigger.to_owned(),
            expansion: expansion.to_owned(),
            created_at: 0,
        }
    }

    fn apply(text: &str, pairs: &[(&str, &str)]) -> String {
        let snippets: Vec<Snippet> = pairs.iter().map(|(t, e)| snippet(t, e)).collect();
        apply_snippets(text, &snippets)
    }

    #[test]
    fn replaces_a_trigger() {
        assert_eq!(
            apply("voici ma signature", &[("ma signature", "Camille")]),
            "voici Camille"
        );
    }

    #[test]
    fn ignores_case() {
        let pairs = [("signature", "SIG")];
        assert_eq!(apply("Signature", &pairs), "SIG");
        assert_eq!(apply("SIGNATURE", &pairs), "SIG");
        assert_eq!(apply("x", &[("X", "y")]), "y");
    }

    #[test]
    fn ignores_accents_in_text_and_trigger() {
        assert_eq!(apply("mon adresse", &[("mon adrèsse", "A")]), "A");
        assert_eq!(apply("Mon Adrésse", &[("mon adresse", "A")]), "A");
        assert_eq!(apply("à bientôt", &[("a bientot", "B")]), "B");
    }

    #[test]
    fn keeps_punctuation_stuck_to_the_trigger() {
        let pairs = [("signature", "Camille")];
        assert_eq!(apply("signature.", &pairs), "Camille.");
        assert_eq!(apply("(signature)", &pairs), "(Camille)");
        assert_eq!(apply("Merci, signature !", &pairs), "Merci, Camille !");
        assert_eq!(apply("« signature »", &pairs), "« Camille »");
    }

    #[test]
    fn tolerates_punctuation_saved_in_the_trigger() {
        assert_eq!(apply("signature.", &[("Signature.", "G")]), "G.");
    }

    #[test]
    fn never_replaces_inside_a_longer_word() {
        let pairs = [("sig", "X")];
        assert_eq!(apply("signature", &pairs), "signature");
        assert_eq!(apply("consig", &pairs), "consig");
        assert_eq!(apply("sig2", &pairs), "sig2");
        assert_eq!(apply("sig", &pairs), "X");
    }

    #[test]
    fn replaces_every_occurrence() {
        assert_eq!(
            apply("adresse puis adresse, et Adresse.", &[("adresse", "@")]),
            "@ puis @, et @."
        );
    }

    #[test]
    fn longest_overlapping_trigger_wins() {
        let pairs = [("adresse", "court"), ("adresse pro", "long")];
        assert_eq!(apply("mon adresse pro", &pairs), "mon long");
        assert_eq!(apply("mon adresse perso", &pairs), "mon court perso");
        let reversed = [("adresse pro", "long"), ("adresse", "court")];
        assert_eq!(apply("adresse pro", &reversed), "long");
    }

    #[test]
    fn does_not_expand_inside_an_expansion() {
        let pairs = [("a", "b c"), ("c", "Z")];
        assert_eq!(apply("a", &pairs), "b c");
    }

    #[test]
    fn keeps_multiline_expansions() {
        assert_eq!(
            apply("signature", &[("signature", "Bien à toi,\nCamille")]),
            "Bien à toi,\nCamille"
        );
    }

    #[test]
    fn leaves_text_without_trigger_untouched() {
        let text = "Rien à remplacer ici, même pas « ma sig ».";
        assert_eq!(apply(text, &[("ma signature", "X")]), text);
        assert_eq!(apply("", &[("x", "y")]), "");
    }

    #[test]
    fn markers_protect_expansions_from_the_cleanup() {
        let snippets = vec![
            snippet("ma signature", "Bien à toi,\nCamille"),
            snippet("mon adresse", "12 rue des Tilleuls, 12000 Rodez"),
            snippet("inutile", "jamais"),
        ];
        let protected = protect_snippets(
            "euh merci ma signature et mon adresse, ma signature",
            &snippets,
        );
        assert_eq!(protected.text, "euh merci ⟦1⟧ et ⟦2⟧, ⟦1⟧");
        assert!(protected.has_snippets());
        assert!(!protected.only_snippets());
        assert_eq!(
            protected.restore("Merci ⟦1⟧ et ⟦2⟧, ⟦1⟧").as_deref(),
            Some(
                "Merci\n\nBien à toi,\nCamille\n\net 12 rue des Tilleuls, 12000 Rodez,\n\nBien à toi,\nCamille"
            )
        );
    }

    #[test]
    fn a_multiline_snippet_becomes_its_own_paragraph() {
        let snippets = vec![snippet("ma signature", "Bien à toi,\nCamille")];
        let protected = protect_snippets("je te rappelle demain ma signature", &snippets);
        // Le point que le modèle a mis après le marqueur termine la phrase.
        assert_eq!(
            protected.restore("Je te rappelle demain ⟦1⟧.").as_deref(),
            Some("Je te rappelle demain.\n\nBien à toi,\nCamille")
        );
        assert_eq!(
            protected.restore("Je te rappelle demain ! ⟦1⟧").as_deref(),
            Some("Je te rappelle demain !\n\nBien à toi,\nCamille")
        );
        // Sans nettoyage, la même mise en page.
        assert_eq!(
            apply(
                "à demain ma signature",
                &[("ma signature", "Bien à toi,\nCamille")]
            ),
            "à demain\n\nBien à toi,\nCamille"
        );
        // Un snippet d'une ligne reste dans la phrase.
        assert_eq!(
            apply("écris à mon adresse merci", &[("mon adresse", "a@b.fr")]),
            "écris à a@b.fr merci"
        );
    }

    #[test]
    fn a_lost_or_invented_marker_rejects_the_cleanup() {
        let snippets = vec![snippet("sig", "G"), snippet("adr", "A")];
        let protected = protect_snippets("sig puis adr", &snippets);
        assert_eq!(protected.restore("⟦1⟧ puis."), None);
        assert_eq!(protected.restore("⟦1⟧ ⟦1⟧ puis ⟦2⟧"), None);
        assert_eq!(protected.restore("⟦1⟧ puis ⟦2⟧ ⟦3⟧"), None);
        assert_eq!(protected.restore("⟦1⟧ puis ⟦2 et ⟦"), None);
        assert_eq!(
            protected.restore("⟦1⟧ puis ⟦2⟧.").as_deref(),
            Some("G puis A.")
        );
    }

    #[test]
    fn a_dictation_made_of_triggers_only_needs_no_cleanup() {
        let snippets = vec![snippet("ma signature", "G")];
        assert!(protect_snippets("Ma signature.", &snippets).only_snippets());
        let none = protect_snippets("bonjour", &snippets);
        assert!(!none.has_snippets());
        assert_eq!(none.text, "bonjour");
        assert_eq!(none.restore("Bonjour.").as_deref(), Some("Bonjour."));
    }

    #[test]
    fn crud_and_validation() {
        let conn = test_conn();
        let added = add(&conn, " ma signature ", "Camille").unwrap();
        assert_eq!(added.trigger, "ma signature");
        assert!(matches!(
            add(&conn, "Ma Signature", "autre"),
            Err(StoreError::DuplicateTrigger)
        ));
        assert!(matches!(
            add(&conn, " ! ", "x"),
            Err(StoreError::EmptyTrigger)
        ));
        assert!(matches!(
            add(&conn, "x", "  "),
            Err(StoreError::EmptyExpansion)
        ));
        let long = "a".repeat(MAX_EXPANSION_CHARS + 1);
        assert!(matches!(
            add(&conn, "long", &long),
            Err(StoreError::ExpansionTooLong(_))
        ));
        let exact = "é".repeat(MAX_EXPANSION_CHARS);
        assert!(add(&conn, "pile", &exact).is_ok());

        let updated = update(&conn, added.id, "ma signature", "G.").unwrap();
        assert_eq!(updated.expansion, "G.");
        assert!(matches!(
            update(&conn, 999, "y", "z"),
            Err(StoreError::NotFound)
        ));
        assert_eq!(delete(&conn, &[added.id, 999]).unwrap(), 1);
        assert_eq!(list(&conn).unwrap().len(), 1);
    }

    #[test]
    fn csv_round_trip_and_merge() {
        let conn = test_conn();
        add(&conn, "adresse", "1 rue; Rodez").unwrap();
        add(&conn, "sig", "Bien à toi,\n\"G\"").unwrap();
        let exported = export_csv(&conn).unwrap();

        let other = test_conn();
        add(&other, "adresse", "ancienne").unwrap();
        let report = import_csv(&other, &exported).unwrap();
        assert_eq!(
            report,
            ImportReport {
                added: 1,
                updated: 1,
                skipped: 0
            }
        );
        let mut got: Vec<(String, String)> = list(&other)
            .unwrap()
            .into_iter()
            .map(|s| (s.trigger, s.expansion))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("adresse".to_owned(), "1 rue; Rodez".to_owned()),
                ("sig".to_owned(), "Bien à toi,\n\"G\"".to_owned()),
            ]
        );

        // Le même fichier de nouveau : rien de nouveau.
        let again = import_csv(&other, &exported).unwrap();
        assert_eq!(again.skipped, 2);
    }

    #[test]
    fn import_skips_invalid_rows() {
        let conn = test_conn();
        let report = import_csv(&conn, "\u{feff}a;b\nseul\n;x\nc;d\n").unwrap();
        assert_eq!(report.added, 2);
        assert_eq!(report.skipped, 2);
    }
}
