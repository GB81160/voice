//! Le petit dialecte CSV utilisé pour l'import et l'export du dictionnaire et des snippets :
//! séparateur `;`, UTF-8 avec ou sans BOM, guillemets doubles autour des champs qui
//! en ont besoin (`""` pour un guillemet à l'intérieur), fins de ligne CRLF ou LF. Écrit avec un
//! BOM et en CRLF pour qu'Excel l'ouvre en UTF-8.

use super::matching::match_key;
use super::StoreError;

const SEPARATOR: char = ';';
const BOM: char = '\u{feff}';

/// Les lignes de `content`. Les lignes vides sont sautées.
pub fn parse(content: &str) -> Result<Vec<Vec<String>>, StoreError> {
    let content = content.strip_prefix(BOM).unwrap_or(content);
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut line = 1usize;
    let mut chars = content.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => in_quotes = false,
                '\n' => {
                    line += 1;
                    field.push('\n');
                }
                '\r' if chars.peek() == Some(&'\n') => {}
                other => field.push(other),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => in_quotes = true,
            SEPARATOR => row.push(std::mem::take(&mut field)),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                line += 1;
                end_row(&mut rows, &mut row, &mut field);
            }
            other => field.push(other),
        }
    }
    if in_quotes {
        return Err(StoreError::Csv(line));
    }
    end_row(&mut rows, &mut row, &mut field);
    Ok(rows)
}

fn end_row(rows: &mut Vec<Vec<String>>, row: &mut Vec<String>, field: &mut String) {
    row.push(std::mem::take(field));
    let row = std::mem::take(row);
    if row.iter().any(|f| !f.trim().is_empty()) {
        rows.push(row);
    }
}

/// Indique si `row` est l'en-tête `expected` (casse et accents ignorés).
#[must_use]
pub fn is_header(row: &[String], expected: &[&str]) -> bool {
    row.len() >= expected.len()
        && expected
            .iter()
            .zip(row)
            .all(|(name, cell)| match_key(cell) == match_key(name))
}

fn needs_quotes(field: &str) -> bool {
    field.contains([SEPARATOR, '"', '\n', '\r'])
        || field.starts_with(char::is_whitespace)
        || field.ends_with(char::is_whitespace)
}

/// `rows` sous forme de texte CSV, BOM en tête.
#[must_use]
pub fn write(rows: &[Vec<String>]) -> String {
    let mut out = String::from(BOM);
    for row in rows {
        for (i, field) in row.iter().enumerate() {
            if i > 0 {
                out.push(SEPARATOR);
            }
            if needs_quotes(field) {
                out.push('"');
                out.push_str(&field.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(field);
            }
        }
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|r| r.iter().map(|f| (*f).to_owned()).collect())
            .collect()
    }

    #[test]
    fn parses_plain_rows_with_and_without_bom() {
        let expected = strings(&[&["a", "b"], &["c", "d"]]);
        assert_eq!(parse("a;b\nc;d").unwrap(), expected);
        assert_eq!(parse("\u{feff}a;b\r\nc;d\r\n").unwrap(), expected);
    }

    #[test]
    fn parses_quotes_separators_and_newlines_inside_fields() {
        let rows = parse("\"a;b\";\"il dit \"\"oui\"\"\"\n\"deux\r\nlignes\";x\n").unwrap();
        assert_eq!(
            rows,
            strings(&[&["a;b", "il dit \"oui\""], &["deux\nlignes", "x"]])
        );
    }

    #[test]
    fn skips_blank_lines_and_keeps_empty_fields() {
        assert_eq!(
            parse("\n\na;\n;\n\nb;c").unwrap(),
            strings(&[&["a", ""], &["b", "c"]])
        );
    }

    #[test]
    fn reports_an_unterminated_quote() {
        assert!(matches!(parse("a;\"b\nc"), Err(StoreError::Csv(2))));
    }

    #[test]
    fn write_then_parse_round_trips() {
        let rows = strings(&[
            &["mot", "forme"],
            &["Kalidoc", ""],
            &[" espace", "a;b"],
            &["guillemet \"x\"", "deux\nlignes"],
            &["accentué", "€"],
        ]);
        let text = write(&rows);
        assert!(text.starts_with('\u{feff}'));
        assert!(text.contains("\r\n"));
        // La dernière cellule vide d'Excel reste un champ.
        assert_eq!(parse(&text).unwrap(), rows);
    }

    #[test]
    fn recognises_header() {
        let row = vec!["Déclencheur".to_owned(), "TEXTE".to_owned()];
        assert!(is_header(&row, &["declencheur", "texte"]));
        assert!(!is_header(&row[..1], &["declencheur", "texte"]));
        let data = vec!["sig".to_owned(), "x".to_owned()];
        assert!(!is_header(&data, &["declencheur", "texte"]));
    }
}
