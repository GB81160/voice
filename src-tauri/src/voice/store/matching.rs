//! Recherche et remplacement par mots entiers, insensibles à la casse et aux accents, partagés par
//! les snippets (déclencheur parlé → texte enregistré) et le dictionnaire (forme mal entendue →
//! orthographe correcte).
//!
//! Règles :
//! - les lettres sont comparées après passage en minuscules et retrait des diacritiques français,
//!   si bien que « Signature », « SIGNATURE » et « signaturé » correspondent tous à `signature` ;
//! - une correspondance doit commencer et finir sur une limite de mot : « signatures » ou
//!   « contre-signature » ne correspondent jamais à `signature` ;
//! - la ponctuation collée au déclencheur reste en place (« signature. » garde
//!   son point après l'expansion) ;
//! - une espace dans un motif correspond à n'importe quelle suite de blancs ;
//! - les traits d'union à l'intérieur des mots sont ignorés (« e-mail » correspond à `email`) ;
//! - quand plusieurs motifs correspondent au même endroit, le plus long l'emporte ;
//! - les remplacements ne sont jamais recherchés de nouveau (un seul passage de gauche à droite).

/// Met `c` en minuscule et retire les diacritiques qu'emploie le français, pour que les comparaisons
/// ignorent à la fois la casse et les accents.
#[must_use]
pub fn fold_char(c: char) -> char {
    let lower = c.to_lowercase().next().unwrap_or(c);
    match lower {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        '\u{2019}' | '\u{02bc}' => '\'',
        other => other,
    }
}

/// Caractères qui appartiennent à un mot. Le trait d'union relie les mots composés
/// (« rendez-vous »), pour qu'un motif ne corresponde jamais à la moitié de l'un d'eux.
#[must_use]
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// `text` normalisé pour la comparaison : casse, accents et suites de blancs ignorés,
/// caractères hors mot retirés aux deux bouts. Deux chaînes de même clé
/// sont le même déclencheur ou la même forme du dictionnaire.
#[must_use]
pub fn match_key(text: &str) -> String {
    pattern_of(text).into_iter().collect()
}

/// Le motif normalisé de `text`, ou un vecteur vide quand il ne contient aucun mot.
fn pattern_of(text: &str) -> Vec<char> {
    let trimmed = text.trim_matches(|c: char| !is_word_char(c) || c == '-');
    let mut pattern = Vec::with_capacity(trimmed.len());
    let mut in_space = false;
    for c in trimmed.chars() {
        if c.is_whitespace() {
            in_space = true;
            continue;
        }
        // « e-mail » et « email » sont le même mot pour le modèle de reconnaissance vocale.
        if c == '-' {
            continue;
        }
        if in_space && !pattern.is_empty() {
            pattern.push(' ');
        }
        in_space = false;
        pattern.push(fold_char(c));
    }
    pattern
}

/// Ce qu'il faut mettre à la place d'une correspondance.
pub enum Replacement<'a> {
    /// Le texte tel qu'enregistré (snippets).
    Verbatim(&'a str),
    /// Le texte, avec sa première lettre en majuscule quand le texte trouvé
    /// commençait par une majuscule (corrections du dictionnaire en début de phrase).
    MatchInitialCase(&'a str),
}

/// Un motif et ce qui le remplace.
pub struct Rule<'a> {
    pattern: Vec<char>,
    replacement: Replacement<'a>,
}

impl<'a> Rule<'a> {
    /// Une règle qui remplace `pattern`, ou `None` quand il ne contient aucun mot.
    #[must_use]
    pub fn new(pattern: &str, replacement: Replacement<'a>) -> Option<Self> {
        let pattern = pattern_of(pattern);
        (!pattern.is_empty()).then_some(Self {
            pattern,
            replacement,
        })
    }
}

/// L'index juste après une correspondance de `pattern` commençant à `start`, s'il y en a une.
fn match_at(text: &[char], folded: &[char], start: usize, pattern: &[char]) -> Option<usize> {
    let mut j = start;
    for &p in pattern {
        if p == ' ' {
            if !text.get(j).is_some_and(|c| c.is_whitespace()) {
                return None;
            }
            while text.get(j).is_some_and(|c| c.is_whitespace()) {
                j += 1;
            }
        } else {
            // Un trait d'union à l'intérieur d'un mot du texte est sauté : le motif
            // n'en a pas (voir `pattern_of`).
            if j > start && folded.get(j) == Some(&'-') {
                j += 1;
            }
            if folded.get(j) != Some(&p) {
                return None;
            }
            j += 1;
        }
    }
    Some(j)
}

/// Remplace chaque correspondance par mot entier de `rules` dans `text` (voir la
/// documentation du module pour les règles).
#[must_use]
pub fn replace_all(text: &str, rules: &[Rule<'_>]) -> String {
    if rules.is_empty() {
        return text.to_owned();
    }
    let mut ordered: Vec<&Rule<'_>> = rules.iter().collect();
    ordered.sort_by_key(|rule| std::cmp::Reverse(rule.pattern.len()));

    let chars: Vec<char> = text.chars().collect();
    let folded: Vec<char> = chars.iter().copied().map(fold_char).collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let at_word_start = i == 0 || !is_word_char(chars[i - 1]);
        if at_word_start {
            let found = ordered.iter().find_map(|rule| {
                match_at(&chars, &folded, i, &rule.pattern)
                    .filter(|&end| chars.get(end).is_none_or(|&c| !is_word_char(c)))
                    .map(|end| (rule, end))
            });
            if let Some((rule, end)) = found {
                push_replacement(&mut out, &rule.replacement, chars[i]);
                i = end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn push_replacement(out: &mut String, replacement: &Replacement<'_>, matched_first: char) {
    match replacement {
        Replacement::Verbatim(text) => out.push_str(text),
        Replacement::MatchInitialCase(text) => {
            let mut chars = text.chars();
            match chars.next() {
                Some(first) if matched_first.is_uppercase() && first.is_lowercase() => {
                    out.extend(first.to_uppercase());
                    out.push_str(chars.as_str());
                }
                _ => out.push_str(text),
            }
        }
    }
}

/// Nombre de mots dans `text` : morceaux séparés par des blancs contenant au moins
/// une lettre ou un chiffre (un « – » ou un « ? » isolé n'est pas un mot).
#[must_use]
pub fn count_words(text: &str) -> u32 {
    let count = text
        .split_whitespace()
        .filter(|piece| piece.chars().any(char::is_alphanumeric))
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verbatim(pattern: &str, text: &'static str) -> Rule<'static> {
        Rule::new(pattern, Replacement::Verbatim(text)).unwrap()
    }

    #[test]
    fn folds_case_and_accents() {
        assert_eq!(fold_char('É'), 'e');
        assert_eq!(fold_char('ç'), 'c');
        assert_eq!(fold_char('Ô'), 'o');
        assert_eq!(fold_char('\u{2019}'), '\'');
        assert_eq!(fold_char('z'), 'z');
    }

    #[test]
    fn match_key_ignores_case_accents_spaces_and_edge_punctuation() {
        assert_eq!(match_key("  Ma   Signaturé. "), "ma signature");
        assert_eq!(match_key("«adresse»"), "adresse");
        assert_eq!(match_key("..."), "");
    }

    #[test]
    fn empty_pattern_is_rejected() {
        assert!(Rule::new(" ?! ", Replacement::Verbatim("x")).is_none());
    }

    #[test]
    fn leaves_text_alone_without_rules() {
        assert_eq!(replace_all("bonjour", &[]), "bonjour");
    }

    #[test]
    fn match_initial_case_capitalises_at_sentence_start() {
        let rules = [Rule::new("kali doc", Replacement::MatchInitialCase("kalidoc")).unwrap()];
        assert_eq!(replace_all("Kali doc marche", &rules), "Kalidoc marche");
        assert_eq!(replace_all("avec kali doc", &rules), "avec kalidoc");
    }

    #[test]
    fn whitespace_run_in_text_matches_single_space() {
        let rules = [verbatim("ma signature", "X")];
        assert_eq!(replace_all("ma \t signature", &rules), "X");
        assert_eq!(replace_all("masignature", &rules), "masignature");
    }

    #[test]
    fn does_not_match_inside_compound_words() {
        let rules = [verbatim("vous", "X")];
        assert_eq!(replace_all("rendez-vous", &rules), "rendez-vous");
        assert_eq!(replace_all("vous-même", &rules), "vous-même");
        assert_eq!(replace_all("vous, même", &rules), "X, même");
    }

    #[test]
    fn hyphens_inside_words_do_not_matter() {
        // Le modèle de reconnaissance vocale écrit « e-mail » pour un déclencheur enregistré comme « email ».
        let rules = [verbatim("mon adresse email", "X")];
        assert_eq!(replace_all("à mon adresse e-mail.", &rules), "à X.");
        assert_eq!(replace_all("à mon adresse email.", &rules), "à X.");
        let rules = [verbatim("rendez-vous", "Y")];
        assert_eq!(replace_all("un rendezvous", &rules), "un Y");
        assert_eq!(replace_all("un rendez-vous", &rules), "un Y");
        assert_eq!(match_key("E-mail"), match_key("email"));
        // Toujours des mots entiers seulement.
        let rules = [verbatim("signature", "Z")];
        assert_eq!(replace_all("contre-signature", &rules), "contre-signature");
    }

    #[test]
    fn counts_words() {
        assert_eq!(count_words(""), 0);
        assert_eq!(count_words("  Bonjour à tous ! "), 3);
        assert_eq!(count_words("l'adresse – c'est 12 rue"), 4);
    }
}
