//! Le texte d'une prise de parole coupé en phrases, chacune datée par sa position dans le
//! texte : une phrase qui commence à 40 % des caractères commence à 40 % de
//! la parole de la prise. Les pauses à l'intérieur de la prise sont sautées : le temps
//! n'est donc réparti que sur la parole trouvée par le détecteur, et une phrase dont
//! l'estimation tombe près de la fin d'une pause nette commence avec la parole qui
//! la suit (on marque une pause entre les phrases). Une phrase qui s'étire (un modèle
//! peut omettre les points dans un débit rapide) est aussi coupée à ses virgules qui
//! tombent sur une pause, pour qu'un clic dessus n'atterrisse jamais loin de ce qui a été dit.

/// Une pause d'au moins cette durée peut ouvrir une phrase.
const SNAP_PAUSE_MS: i64 = 300;
/// Jusqu'où une estimation se déplace vers la parole qui suit une telle pause.
const SNAP_MS: i64 = 1_500;
/// Une phrase plus longue que ceci est aussi coupée à ses virgules qui tombent sur une
/// pause (un modèle peut omettre les points dans un débit rapide).
const LONG_MS: i64 = 8_000;
/// N'importe quelle pause trouvée par le détecteur peut suivre une telle virgule.
const COMMA_PAUSE_MS: i64 = 1;
/// Le morceau le plus court d'une telle coupe.
const MIN_CLAUSE_MS: i64 = 1_000;
/// Un premier passage de « parole » plus court que ceci, seul avant une pause d'au
/// moins [`BLIP_PAUSE_MS`], est un bruit (un clic, une respiration), sauf si une
/// phrase du texte y tient.
const BLIP_MS: i64 = 600;
const BLIP_PAUSE_MS: i64 = 1_000;

/// Abréviations dont le point ne termine pas une phrase (« M. Dupont »).
const ABBREVIATIONS: &[&str] = &[
    "M", "MM", "Mme", "Mmes", "Mlle", "Mlles", "Me", "Dr", "Pr", "St", "Ste", "cf", "Cf", "ex",
    "Ex", "p", "env", "av", "bd", "vs", "réf", "tél", "Tél", "n°", "N°",
];

/// Caractères qui terminent une phrase.
fn is_terminal(c: char) -> bool {
    matches!(c, '.' | '?' | '!' | '…')
}

/// Signes fermants qui restent avec la phrase qu'ils terminent.
fn is_closing(c: char) -> bool {
    matches!(c, '»' | '"' | '”' | ')' | '\'' | '’')
}

/// Le mot qui finit juste avant l'octet `end` de `text`, sans les signes
/// ouvrants.
fn word_before(text: &str, end: usize) -> &str {
    let head = &text[..end];
    let start = head.rfind(char::is_whitespace).map_or(0, |i| {
        i + head[i..].chars().next().map_or(1, char::len_utf8)
    });
    head[start..].trim_start_matches(['«', '(', '"', '“', '\''])
}

/// Indique si le point à l'octet `at` appartient à une abréviation, d'après le
/// texte qui le suit.
fn is_abbreviation(text: &str, at: usize, rest: &str) -> bool {
    let word = word_before(text, at);
    if ABBREVIATIONS.contains(&word) {
        return true;
    }
    // Une initiale (« J. Dupont »).
    let mut chars = word.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_uppercase() {
            return true;
        }
    }
    // « etc. » ne termine une phrase que devant une majuscule.
    word == "etc"
        && rest
            .trim_start()
            .chars()
            .next()
            .is_some_and(|c| !c.is_uppercase())
}

/// Une phrase et l'endroit où elle commence dans le texte, en caractères.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sentence {
    pub start_char: usize,
    pub text: String,
}

/// Coupe `text` après `. ? ! …` suivis d'un espace ou de la fin, sauf
/// après une abréviation.
#[must_use]
pub fn split(text: &str) -> Vec<Sentence> {
    let mut out = Vec::new();
    let mut start = 0; // octet
    let mut iter = text.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if !is_terminal(c) {
            continue;
        }
        let mut end = i + c.len_utf8();
        while let Some(&(j, next)) = iter.peek() {
            if is_terminal(next) || is_closing(next) {
                end = j + next.len_utf8();
                iter.next();
            } else {
                break;
            }
        }
        // Un guillemet fermant français vient après un espace (« stop. »).
        let spaced = &text[end..];
        let trimmed = spaced.trim_start();
        if trimmed.starts_with('»') && trimmed.len() < spaced.len() {
            end = text.len() - trimmed.len() + '»'.len_utf8();
            while iter.peek().is_some_and(|&(j, _)| j < end) {
                iter.next();
            }
        }
        let rest = &text[end..];
        let at_boundary = rest.is_empty() || rest.starts_with(char::is_whitespace);
        if !at_boundary || (c == '.' && is_abbreviation(text, i, rest)) {
            continue;
        }
        push(&mut out, text, start, end);
        start = end;
    }
    push(&mut out, text, start, text.len());
    out
}

fn push(out: &mut Vec<Sentence>, text: &str, from: usize, to: usize) {
    let piece = &text[from..to];
    let trimmed = piece.trim_start();
    let lead = piece.len() - trimmed.len();
    let trimmed = trimmed.trim_end();
    if trimmed.is_empty() {
        return;
    }
    out.push(Sentence {
        start_char: text[..from + lead].chars().count(),
        text: trimmed.to_owned(),
    });
}

/// Le temps à la fraction `fraction` (0..1) de la parole dans `spans` (dans l'ordre, en ms).
#[must_use]
pub fn time_at(spans: &[(i64, i64)], fraction: f64) -> i64 {
    let total: i64 = spans.iter().map(|(a, b)| (b - a).max(0)).sum();
    let Some(&(first, _)) = spans.first() else {
        return 0;
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let mut left = (fraction.clamp(0.0, 1.0) * total as f64).round() as i64;
    for &(a, b) in spans {
        let length = (b - a).max(0);
        if left <= length {
            return a + left;
        }
        left -= length;
    }
    spans.last().map_or(first, |&(_, b)| b)
}

/// Le début de la parole qui suit une pause d'au moins `min_pause` ms, la plus
/// proche de `estimate`, à moins de [`SNAP_MS`].
fn nearest_pause(spans: &[(i64, i64)], estimate: i64, min_pause: i64) -> Option<i64> {
    spans
        .windows(2)
        .filter(|pair| pair[1].0 - pair[0].1 >= min_pause)
        .map(|pair| pair[1].0)
        .filter(|start| (start - estimate).abs() <= SNAP_MS)
        .min_by_key(|start| (start - estimate).abs())
}

/// `estimate`, déplacé au début de la parole qui suit une pause nette quand
/// il y en a une à moins de [`SNAP_MS`].
#[must_use]
pub fn snap(spans: &[(i64, i64)], estimate: i64) -> i64 {
    nearest_pause(spans, estimate, SNAP_PAUSE_MS).unwrap_or(estimate)
}

/// Une phrase avec son temps, depuis le début de la réunion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedSentence {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// Où `sentence`, qui va de `start` à `end` ms, peut aussi être coupée :
/// après chaque virgule dont le temps estimé (`at`, à partir d'une position en
/// caractères) tombe sur une pause trouvée par le détecteur. Renvoie le temps de début et le texte
/// de chaque morceau ; les morceaux durent au moins [`MIN_CLAUSE_MS`].
fn clauses(
    sentence: &Sentence,
    (start, end): (i64, i64),
    spans: &[(i64, i64)],
    at: impl Fn(usize) -> i64,
) -> Vec<(i64, String)> {
    let text = sentence.text.as_str();
    let mut out = Vec::new();
    let (mut from, mut last) = (0, start);
    for (comma, _) in text.match_indices(',') {
        let after = comma + 1;
        let rest = &text[after..];
        let next = after + (rest.len() - rest.trim_start().len());
        if next == after || next >= text.len() {
            // Non suivie d'un espace (« 3,5 »), ou à la fin.
            continue;
        }
        let estimate = at(sentence.start_char + text[..next].chars().count());
        let Some(pause) = nearest_pause(spans, estimate, COMMA_PAUSE_MS) else {
            continue;
        };
        if pause < last + MIN_CLAUSE_MS || pause > end - MIN_CLAUSE_MS {
            continue;
        }
        out.push((last, text[from..after].trim().to_owned()));
        (from, last) = (next, pause);
    }
    out.push((last, text[from..].trim().to_owned()));
    out
}

/// `spans` sans bruit en tête : un premier intervalle plus court que [`BLIP_MS`]
/// avant une pause de [`BLIP_PAUSE_MS`] ou plus ne reste que si une phrase
/// commence juste après cette pause (« Oui. » puis le reste). Sinon aucune
/// phrase n'y commence, et la première commencerait sur un bruit, des secondes
/// avant ses mots.
fn without_leading_blip<'a>(
    spans: &'a [(i64, i64)],
    sentences: &[Sentence],
    total: usize,
) -> &'a [(i64, i64)] {
    let [(a, b), (next, _), ..] = spans else {
        return spans;
    };
    if b - a >= BLIP_MS || next - b < BLIP_PAUSE_MS {
        return spans;
    }
    #[allow(clippy::cast_precision_loss)]
    let holds_a_sentence = sentences
        .iter()
        .skip(1)
        .any(|s| snap(spans, time_at(spans, s.start_char as f64 / total as f64)) == *next);
    if holds_a_sentence {
        spans
    } else {
        &spans[1..]
    }
}

/// Les phrases de `text`, transcrites à partir des intervalles de parole `spans` ; chacune finit là où
/// la suivante commence, la dernière là où la parole finit. Une phrase plus longue que
/// [`LONG_MS`] est aussi coupée à ses virgules qui tombent sur une pause. Une phrase
/// ne commence jamais dans un bruit en tête (voir [`without_leading_blip`]).
#[must_use]
pub fn timed(text: &str, spans: &[(i64, i64)]) -> Vec<TimedSentence> {
    let text = text.trim();
    let total = text.chars().count().max(1);
    let sentences = split(text);
    let spans = without_leading_blip(spans, &sentences, total);
    #[allow(clippy::cast_precision_loss)]
    let at = |char: usize| time_at(spans, char as f64 / total as f64);
    let end = spans.last().map_or(0, |&(_, b)| b);
    let mut starts: Vec<i64> = Vec::with_capacity(sentences.len());
    for (i, sentence) in sentences.iter().enumerate() {
        let estimate = at(sentence.start_char);
        // La première phrase commence avec la parole ; les autres jamais
        // avant la précédente.
        let start = if i == 0 {
            estimate
        } else {
            snap(spans, estimate).max(starts[i - 1])
        };
        starts.push(start);
    }
    let mut pieces: Vec<(i64, String)> = Vec::with_capacity(sentences.len());
    for (i, sentence) in sentences.into_iter().enumerate() {
        let next = starts.get(i + 1).copied().unwrap_or(end);
        if next - starts[i] > LONG_MS {
            pieces.extend(clauses(&sentence, (starts[i], next), spans, at));
        } else {
            pieces.push((starts[i], sentence.text));
        }
    }
    let ends: Vec<i64> = pieces.iter().skip(1).map(|&(start, _)| start).collect();
    pieces
        .into_iter()
        .enumerate()
        .map(|(i, (start, text))| TimedSentence {
            start_ms: start,
            end_ms: ends.get(i).copied().unwrap_or(end).max(start),
            text,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(text: &str) -> Vec<String> {
        split(text).into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn splits_on_end_marks_followed_by_a_space() {
        assert_eq!(
            texts("Bonjour à tous. On commence ? Oui ! Bien… Alors"),
            vec![
                "Bonjour à tous.",
                "On commence ?",
                "Oui !",
                "Bien…",
                "Alors"
            ]
        );
        // Les nombres décimaux et les URL restent entiers.
        assert_eq!(
            texts("La version 3.5 est sur voice.fr aujourd'hui."),
            vec!["La version 3.5 est sur voice.fr aujourd'hui."]
        );
        assert_eq!(
            texts("Quoi ?! Non... Si."),
            vec!["Quoi ?!", "Non...", "Si."]
        );
        assert_eq!(
            texts("Il a dit « stop. » Puis rien."),
            vec!["Il a dit « stop. »", "Puis rien."]
        );
        assert_eq!(
            texts("Il a dit «\u{a0}stop.\u{a0}» Puis rien."),
            vec!["Il a dit «\u{a0}stop.\u{a0}»", "Puis rien."]
        );
    }

    #[test]
    fn abbreviations_do_not_end_a_sentence() {
        assert_eq!(
            texts("J'ai vu M. Dupont et Mme Martin. Le Dr. Petit aussi."),
            vec!["J'ai vu M. Dupont et Mme Martin.", "Le Dr. Petit aussi."]
        );
        assert_eq!(
            texts("Signé J. Durand hier."),
            vec!["Signé J. Durand hier."]
        );
        assert_eq!(
            texts("Des pommes, des poires, etc. et des noix. Fin."),
            vec!["Des pommes, des poires, etc. et des noix.", "Fin."]
        );
        assert_eq!(
            texts("On a fini, etc. Ensuite"),
            vec!["On a fini, etc.", "Ensuite"]
        );
    }

    #[test]
    fn sentence_starts_are_counted_in_characters() {
        let sentences = split("  Été. Ça va ?");
        assert_eq!(sentences[0].start_char, 2);
        assert_eq!(sentences[1].start_char, 7);
        assert_eq!(split("").len(), 0);
        assert_eq!(split("   ").len(), 0);
    }

    #[test]
    fn time_skips_the_pauses() {
        let spans = [(1_000, 3_000), (5_000, 7_000)];
        assert_eq!(time_at(&spans, 0.0), 1_000);
        assert_eq!(time_at(&spans, 0.25), 2_000);
        assert_eq!(time_at(&spans, 0.5), 3_000);
        assert_eq!(time_at(&spans, 0.75), 6_000);
        assert_eq!(time_at(&spans, 1.0), 7_000);
        assert_eq!(time_at(&spans, 2.0), 7_000);
        assert_eq!(time_at(&[], 0.5), 0);
    }

    #[test]
    fn sentences_are_timed_in_proportion() {
        // Deux phrases de 10 caractères chacune (plus l'espace) sur 4 s.
        let text = "Abcdefghi. Klmnopqrs.";
        let timed = timed(text, &[(10_000, 14_000)]);
        assert_eq!(timed.len(), 2);
        assert_eq!((timed[0].start_ms, timed[0].end_ms), (10_000, 12_095));
        assert_eq!((timed[1].start_ms, timed[1].end_ms), (12_095, 14_000));
        assert_eq!(timed[1].text, "Klmnopqrs.");
    }

    #[test]
    fn a_sentence_near_a_pause_starts_after_it() {
        // « Bonjour Marc. » avant une pause de 1,1 s, puis une phrase plus longue.
        let text = "Bonjour Marc. On valide la maquette et on livre vendredi.";
        let timed = timed(text, &[(0, 1_500), (2_600, 6_000)]);
        assert_eq!(timed.len(), 2);
        assert_eq!(timed[0].start_ms, 0);
        // 14 caractères sur 57 tombent à 1,2 s, dans « Marc » : déplacé à 2,6 s.
        assert_eq!(timed[1].start_ms, 2_600);
        assert_eq!(timed[0].end_ms, 2_600);
    }

    #[test]
    fn a_run_on_sentence_is_cut_at_its_commas_on_pauses() {
        let text = "Aaaa aaaa aaaa, bbbb bbbb bbbb, cccc cccc cccc";
        let spans = [(0, 3_000), (3_200, 6_200), (6_400, 9_400)];
        let timed = timed(text, &spans);
        let bounds: Vec<(i64, i64, &str)> = timed
            .iter()
            .map(|t| (t.start_ms, t.end_ms, t.text.as_str()))
            .collect();
        assert_eq!(
            bounds,
            vec![
                (0, 3_200, "Aaaa aaaa aaaa,"),
                (3_200, 6_400, "bbbb bbbb bbbb,"),
                (6_400, 9_400, "cccc cccc cccc"),
            ]
        );
    }

    #[test]
    fn commas_need_a_pause_and_a_long_sentence() {
        let text = "Aaaa aaaa aaaa, bbbb bbbb bbbb, cccc cccc cccc";
        // Pas de pause : un seul morceau.
        assert_eq!(timed(text, &[(0, 9_400)]).len(), 1);
        // Assez court : un seul morceau, même avec des pauses.
        assert_eq!(timed(text, &[(0, 3_000), (3_200, 6_000)]).len(), 1);
        // Une virgule décimale n'est pas une coupe.
        let text = "Aaaa aaaa 3,5 aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa";
        assert_eq!(timed(text, &[(0, 1_000), (1_200, 9_400)]).len(), 1);
        // Les morceaux durent au moins une seconde.
        let text = "Aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa, bb, cccc";
        let spans = [(0, 8_000), (8_200, 8_600), (8_800, 9_400)];
        let timed = timed(text, &spans);
        assert!(timed
            .windows(2)
            .all(|p| p[1].start_ms - p[0].start_ms >= 1_000));
        assert!(timed.last().is_some_and(|t| t.end_ms - t.start_ms >= 1_000));
    }

    /// La réunion du test de recette : un clic à l'ouverture du
    /// micro, 3 s de silence, puis une longue phrase avec des virgules.
    #[test]
    fn a_noise_before_the_speech_never_starts_a_sentence() {
        let text = "Bonjour Claire, je te confirme notre rendez-vous de mardi prochain à dix heures, pour faire le point sur la refonte du site.";
        // Parole à partir de 3,0 s avec des respirations aux virgules.
        let spans = [(0, 320), (3_000, 4_000), (4_150, 8_600), (8_750, 11_000)];
        let timed = timed(text, &spans);
        assert!(timed.iter().all(|t| t.start_ms >= 3_000), "{timed:?}");
        assert_eq!(timed[0].start_ms, 3_000);
        // Sans le bruit, la phrase dure 8 s : pas coupée.
        assert_eq!(timed.len(), 1);
        assert_eq!(timed[0].end_ms, 11_000);
    }

    #[test]
    fn a_short_word_before_a_pause_keeps_its_sentence() {
        let text = "Oui. Bonjour Claire, je te confirme notre rendez-vous de mardi.";
        let spans = [(0, 350), (1_850, 7_000)];
        let timed = timed(text, &spans);
        assert_eq!(timed.len(), 2);
        assert_eq!((timed[0].start_ms, timed[0].text.as_str()), (0, "Oui."));
        assert_eq!(timed[1].start_ms, 1_850);
        // Un premier intervalle long, ou une pause courte, est de la parole : gardé.
        let timed2 = super::timed("Bonjour Claire.", &[(0, 800), (2_000, 3_000)]);
        assert_eq!(timed2[0].start_ms, 0);
        let timed3 = super::timed("Bonjour Claire.", &[(0, 300), (800, 3_000)]);
        assert_eq!(timed3[0].start_ms, 0);
    }

    #[test]
    fn snapping_needs_a_clear_pause_nearby() {
        let spans = [(0, 1_000), (1_100, 3_000), (3_500, 9_000)];
        // L'écart de 100 ms est une respiration, pas une pause.
        assert_eq!(snap(&spans, 1_050), 1_050);
        assert_eq!(snap(&spans, 3_000), 3_500);
        assert_eq!(snap(&spans, 6_000), 6_000);
        assert_eq!(snap(&[], 10), 10);
    }
}
