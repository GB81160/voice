//! Nettoie ce que le modèle renvoie et rejette les réponses qui ne sont pas un
//! nettoyage de la dictée.

/// Retire ce qu'un modèle peut ajouter autour du texte : un bloc de raisonnement,
/// des caractères invisibles, l'emphase Markdown, des guillemets ou balises englobants, et
/// les lignes vides autour.
#[must_use]
pub fn sanitize(raw: &str) -> String {
    let text = clean(raw, true);
    collapse_blank_lines(strip_intro_line(&text).trim())
}

/// Comme [`sanitize`], pour une réponse du mode commande : son Markdown (emphase
/// comprise) reste, car l'instruction a pu le demander.
/// Elle perd aussi une ligne d'introduction (« Voici une version… : ») et un bloc
/// de code qui enveloppe toute la réponse, que les modèles ajoutent malgré le prompt.
#[must_use]
pub fn sanitize_command(raw: &str) -> String {
    let text = clean(raw, false);
    let text = strip_intro_line(&text);
    let text = strip_wrapping_fence(text);
    collapse_blank_lines(text.trim())
}

/// Retire une première ligne qui ne fait qu'annoncer la réponse : elle finit par deux-points,
/// du texte la suit, et elle commence comme une réplique (« Bien sûr », « D'accord »…) ou
/// présente le résultat (« Voici une version… », « Voici le texte… »). « Voici
/// mes horaires : » fait partie du texte et reste.
fn strip_intro_line(s: &str) -> &str {
    const REPLIES: [&str; 5] = ["bien sûr", "d'accord", "très bien", "here is", "here's"];
    const PRESENTS: [&str; 2] = ["voici", "voilà"];
    const RESULT_WORDS: [&str; 11] = [
        "version",
        "prompt",
        "texte",
        "phrase",
        "ponctuation",
        "reformul",
        "réécri",
        "transform",
        "proposition",
        "adapt",
        "résultat",
    ];
    let Some((first, rest)) = s.split_once('\n') else {
        return s;
    };
    let line = first.trim().to_lowercase();
    let reply = REPLIES.iter().any(|o| line.starts_with(o));
    let presents = PRESENTS.iter().any(|o| line.starts_with(o))
        && RESULT_WORDS.iter().any(|w| line.contains(w));
    let announces = line.ends_with(':') && (reply || presents);
    if announces && !rest.trim().is_empty() {
        rest.trim_start()
    } else {
        s
    }
}

/// Retire une clôture de bloc de code Markdown (```` ``` ```` ou ```` ```markdown ````)
/// qui enveloppe toute la réponse.
fn strip_wrapping_fence(s: &str) -> &str {
    let trimmed = s.trim();
    let Some(after_open) = trimmed.strip_prefix("```") else {
        return s;
    };
    let Some((info, body)) = after_open.split_once('\n') else {
        return s;
    };
    if info.trim().contains(' ') {
        return s;
    }
    match body.trim_end().strip_suffix("```") {
        Some(inner) if !inner.contains("```") => inner,
        _ => s,
    }
}

fn clean(raw: &str, drop_emphasis: bool) -> String {
    let text = strip_think_block(raw);
    let text = text.replace(['\u{200B}', '\u{200C}', '\u{200D}', '\u{FEFF}'], "");
    let text = if drop_emphasis {
        text.replace("**", "").replace("__", "")
    } else {
        text
    };
    let text = strip_wrapping_tags(text.trim());
    let text = strip_wrapping_quotes(text.trim());
    collapse_blank_lines(text.trim())
}

/// Retire un bloc `<think>…</think>` en tête (un modèle qui a ignoré
/// `enable_thinking=false`). Un bloc non fermé est laissé intact.
fn strip_think_block(s: &str) -> &str {
    if let Some(rest) = s.trim_start().strip_prefix("<think>") {
        if let Some(end) = rest.find("</think>") {
            return &rest[end + "</think>".len()..];
        }
    }
    s
}

/// Retire une enveloppe `<dictee>`/`<selection>`/`<consigne>` que le modèle a recopiée.
fn strip_wrapping_tags(s: &str) -> &str {
    for tag in ["dictee", "selection", "consigne"] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if let Some(inner) = s.strip_prefix(&open).and_then(|r| r.strip_suffix(&close)) {
            return inner;
        }
    }
    s
}

/// Retire les guillemets qui entourent tout le texte, quand ils n'apparaissent nulle part ailleurs.
fn strip_wrapping_quotes(s: &str) -> &str {
    for (open, close) in [("« ", " »"), ("«", "»"), ("\"", "\""), ("“", "”")] {
        if let Some(inner) = s.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
            if !inner.contains(open.trim()) && !inner.contains(close.trim()) {
                return inner.trim();
            }
        }
    }
    s
}

/// Garde les paragraphes, mais jamais plus d'une ligne vide entre eux.
fn collapse_blank_lines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank_run = 0;
    for line in s.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// Indique si un résultat de nettoyage dit vraisemblablement la même chose que `input`.
///
/// Un nettoyage retire les hésitations et les répétitions et réécrit les nombres : il
/// n'est donc jamais beaucoup plus long que la dictée, et ne raccourcit beaucoup que si la
/// dictée était surtout du remplissage. Un modèle qui a répondu à une question dictée,
/// ou ajouté une salutation, échoue au contrôle de longueur et le texte brut est collé
/// à la place. Les entrées courtes reçoivent une marge absolue (ponctuation, « 15 h »).
#[must_use]
pub fn is_plausible_cleanup(input: &str, output: &str) -> bool {
    let input_len = input.trim().chars().count();
    let output_len = output.trim().chars().count();
    if output_len == 0 {
        return false;
    }
    let max = input_len + input_len / 4 + 24;
    let min = (input_len / 4).saturating_sub(8);
    (min..=max).contains(&output_len)
}

/// Mots qu'un prompt peut ajouter autour de ceux de l'utilisateur : noms de sections et
/// verbes qui s'adressent à l'IA.
const PROMPT_WORDS: [&str; 52] = [
    "tache",
    "taches",
    "contexte",
    "contrainte",
    "contraintes",
    "format",
    "attendu",
    "attendue",
    "prompt",
    "redige",
    "rediger",
    "ecris",
    "ecrire",
    "cree",
    "creer",
    "etablis",
    "etablir",
    "fournis",
    "fournir",
    "donne",
    "donner",
    "analyse",
    "analyser",
    "compare",
    "comparer",
    "liste",
    "listes",
    "resume",
    "resumer",
    "points",
    "point",
    "objectif",
    "demande",
    "sortie",
    "consigne",
    "texte",
    "document",
    "identifie",
    "identifier",
    "presente",
    "presenter",
    "indique",
    "indiquer",
    "elements",
    "produis",
    "produire",
    "genere",
    "generer",
    "propose",
    "proposer",
    "fais",
    "faire",
];

/// Derniers contrôles sur une réponse du mode commande, avec ce que l'utilisateur a demandé :
/// - le gras et le souligné partent, sauf si la sélection en avait ou que l'instruction
///   demande du gras (les modèles en ajoutent malgré le prompt) ;
/// - pour un prompt, les éléments de liste faits surtout de mots présents ni dans la
///   sélection ni dans l'instruction sont retirés, une section restée vide aussi :
///   un petit modèle remplit les prompts de contraintes que personne n'a données.
#[must_use]
pub fn guard_command(answer: &str, instruction: &str, selection: Option<&str>) -> String {
    let asked = fold(instruction);
    let keep_bold = asked.contains("gras") || selection.is_some_and(|s| s.contains("**"));
    let text = if keep_bold {
        answer.to_owned()
    } else {
        answer.replace("**", "").replace("__", "")
    };
    let Some(selection) = selection.filter(|_| asked.contains("prompt")) else {
        return text;
    };
    let source: std::collections::HashSet<String> = words(&format!("{instruction} {selection}"))
        .map(|w| stem(&w))
        .collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut dropped = 0_usize;
    for line in text.lines() {
        let item = line.trim_start();
        if item.starts_with("- ") || item.starts_with("* ") {
            let own: Vec<String> = words(line)
                .filter(|w| !PROMPT_WORDS.contains(&w.as_str()))
                .collect();
            let known = own.iter().filter(|w| source.contains(&stem(w))).count();
            if !own.is_empty() && known * 2 < own.len() {
                dropped += 1;
                continue;
            }
        }
        kept.push(line);
    }
    let filtered = if dropped == 0 {
        text
    } else {
        tracing::debug!(
            dropped,
            "mode commande : lignes inventées retirées du prompt"
        );
        collapse_blank_lines(&drop_empty_sections(&kept))
    };
    restore_facts(&filtered, selection)
}

/// Noms et nombres de la sélection qu'un prompt doit garder : un mot avec une
/// majuscule qui n'ouvre pas sa phrase (« Nuvelia », « Rodez »),
/// ou un mot avec un chiffre (« 1500 », « 3 »).
fn facts(sentence: &str) -> Vec<&str> {
    sentence
        .split_whitespace()
        .enumerate()
        .map(|(i, w)| (i, w.trim_matches(|c: char| !c.is_alphanumeric())))
        .filter(|(i, w)| {
            let named = *i > 0 && w.chars().count() >= 3 && w.starts_with(char::is_uppercase);
            named || w.chars().any(|c| c.is_ascii_digit())
        })
        .map(|(_, w)| w)
        .collect()
}

/// Remet, mot pour mot dans la section « Contexte », chaque phrase de la
/// sélection dont le prompt a perdu le nom ou le nombre : un petit modèle oublie
/// parfois le nom du client, que l'utilisateur doit alors remarquer et retaper.
fn restore_facts(prompt: &str, selection: &str) -> String {
    let have = fold(prompt);
    let missing: Vec<&str> = selection
        .split_inclusive(['.', '!', '?'])
        .map(str::trim)
        .filter(|s| facts(s).iter().any(|f| !have.contains(&fold(f))))
        .collect();
    if missing.is_empty() {
        return prompt.to_owned();
    }
    tracing::debug!(
        sentences = missing.len(),
        "mode commande : phrases remises dans le prompt"
    );
    let added: Vec<String> = missing.iter().map(|s| format!("- {s}")).collect();
    let mut lines: Vec<String> = prompt.lines().map(str::to_owned).collect();
    if let Some(at) = lines
        .iter()
        .position(|l| fold(l).starts_with("## contexte"))
    {
        // Fin de la section : le titre suivant, ou la fin.
        let end = lines[at + 1..]
            .iter()
            .position(|l| l.starts_with('#'))
            .map_or(lines.len(), |p| at + 1 + p);
        let mut insert = end;
        while insert > at + 1 && lines[insert - 1].trim().is_empty() {
            insert -= 1;
        }
        lines.splice(insert..insert, added);
    } else {
        lines.push(String::new());
        lines.push("## Contexte".to_owned());
        lines.extend(added);
    }
    collapse_blank_lines(&lines.join("\n"))
}

/// Titres `##` sans rien dessous avant le titre suivant ou la fin.
fn drop_empty_sections(lines: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with("##") {
            let next = lines[i + 1..].iter().find(|l| !l.trim().is_empty());
            if next.is_none_or(|l| l.starts_with('#')) {
                continue;
            }
        }
        out.push(line);
    }
    out.join("\n")
}

/// En minuscules, sans accents français.
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'â' | 'ä' => out.push('a'),
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'î' | 'ï' => out.push('i'),
            'ô' | 'ö' => out.push('o'),
            'ù' | 'û' | 'ü' => out.push('u'),
            'ç' => out.push('c'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            _ => out.push(c),
        }
    }
    out
}

/// Mots de quatre caractères ou plus, normalisés.
fn words(s: &str) -> impl Iterator<Item = String> {
    fold(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .into_iter()
}

/// Les cinq premiers caractères : « adaptée » et « adapter » se rejoignent.
fn stem(word: &str) -> String {
    word.chars().take(5).collect()
}

/// La ponctuation finale que le ton demande, qu'un petit modèle oublie souvent :
/// un message décontracté d'une phrase perd son point final, un texte soutenu qui finit
/// sur un mot en reçoit un. Les points d'interrogation et d'exclamation, les points de suspension et les textes de
/// plusieurs phrases ou lignes sont laissés tels quels.
#[must_use]
pub fn finish_tone(text: &str, tone: crate::voice::store::style::StyleTone) -> String {
    use crate::voice::store::style::StyleTone;
    let body = text.trim_end();
    let tail = &text[body.len()..];
    match tone {
        StyleTone::Casual => {
            let Some(rest) = body.strip_suffix('.') else {
                return text.to_owned();
            };
            // Une phrase, une ligne, pas de marqueur de snippet, pas de points de suspension.
            let single = !rest.contains(['.', '!', '?', '…', '⟦', '\n']);
            if single && !rest.trim().is_empty() {
                format!("{rest}{tail}")
            } else {
                text.to_owned()
            }
        }
        StyleTone::Formal => {
            if body.chars().last().is_some_and(char::is_alphanumeric) {
                format!("{body}.{tail}")
            } else {
                text.to_owned()
            }
        }
        StyleTone::Neutral => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::store::style::StyleTone;

    #[test]
    fn a_casual_one_sentence_message_loses_its_final_period() {
        let casual = |t: &str| finish_tone(t, StyleTone::Casual);
        assert_eq!(
            casual("Bonjour Marc, merci pour ton retour."),
            "Bonjour Marc, merci pour ton retour"
        );
        assert_eq!(casual("Ok, à demain.\n"), "Ok, à demain\n");
        // Gardés : questions, exclamations, points de suspension, plusieurs phrases ou lignes.
        for kept in [
            "Tu viens ce soir ?",
            "Super !",
            "On verra...",
            "Merci. À demain.",
            "Salut\nÀ demain.",
            "Voici ⟦1⟧.",
            ".",
        ] {
            assert_eq!(casual(kept), kept);
        }
    }

    #[test]
    fn a_formal_text_ending_on_a_word_gets_a_period() {
        let formal = |t: &str| finish_tone(t, StyleTone::Formal);
        assert_eq!(
            formal("Bonjour Marc, merci pour votre retour"),
            "Bonjour Marc, merci pour votre retour."
        );
        assert_eq!(formal("Cordialement\n"), "Cordialement.\n");
        for kept in ["Merci.", "Pouvez-vous confirmer ?", "Voici ⟦1⟧", ""] {
            assert_eq!(formal(kept), kept);
        }
    }

    #[test]
    fn a_neutral_text_is_left_as_it_is() {
        for text in ["Bonjour Marc", "Bonjour Marc."] {
            assert_eq!(finish_tone(text, StyleTone::Neutral), text);
        }
    }

    #[test]
    fn a_prompt_loses_the_constraints_nobody_gave() {
        let selection =
            "Fais-moi une liste de courses pour un pique-nique de dix personnes samedi.";
        let answer = "# Liste de courses pour un pique-nique\n\n## Tâche\nFais-moi une liste de courses pour un pique-nique.\n\n## Contexte\n- Pour dix personnes.\n- Prévu samedi.\n\n## Contraintes\n- Variété des aliments (plats, boissons, desserts).\n- Options équilibrées et adaptées.";
        assert_eq!(
            guard_command(answer, "Transforme ça en prompt.", Some(selection)),
            "# Liste de courses pour un pique-nique\n\n## Tâche\nFais-moi une liste de courses pour un pique-nique.\n\n## Contexte\n- Pour dix personnes.\n- Prévu samedi."
        );
    }

    #[test]
    fn a_prompt_gets_back_a_name_it_lost() {
        let selection = "Mon client Nuvelia veut migrer quinze sites WordPress vers un nouveau serveur ce week-end. Il faut une checklist de migration étape par étape.";
        let answer = "# Migration de sites WordPress\n\n## Tâche\nCrée une checklist de migration étape par étape.\n\n## Contexte\n- Quinze sites WordPress.\n\n## Contraintes\n- Ce week-end.";
        assert_eq!(
            guard_command(answer, "Transforme ça en prompt.", Some(selection)),
            "# Migration de sites WordPress\n\n## Tâche\nCrée une checklist de migration étape par étape.\n\n## Contexte\n- Quinze sites WordPress.\n- Mon client Nuvelia veut migrer quinze sites WordPress vers un nouveau serveur ce week-end.\n\n## Contraintes\n- Ce week-end."
        );
        // Rien de perdu : rien d'ajouté.
        let whole = "# A\n\n## Tâche\nAide Nuvelia à migrer quinze sites WordPress ce week-end, étape par étape.";
        assert_eq!(
            guard_command(whole, "Transforme ça en prompt.", Some(selection)),
            whole
        );
        // Pas encore de section Contexte : une est ajoutée à la fin.
        assert_eq!(
            guard_command(
                "# A\n\n## Tâche\nMigre les sites.",
                "Fais-en un prompt.",
                Some("Le budget est de 1500 euros.")
            ),
            "# A\n\n## Tâche\nMigre les sites.\n\n## Contexte\n- Le budget est de 1500 euros."
        );
    }

    #[test]
    fn the_guard_only_touches_prompts_and_bold() {
        let list = "- Acheter du pain\n- Appeler le plombier";
        // Pas un prompt : une liste traduite ou reformulée garde chaque ligne.
        assert_eq!(
            guard_command(
                "- Buy bread\n- Call the plumber",
                "Traduis en anglais.",
                Some(list)
            ),
            "- Buy bread\n- Call the plumber"
        );
        assert_eq!(
            guard_command("Merci **beaucoup**.", "Reformule.", Some("Merci.")),
            "Merci beaucoup."
        );
        assert_eq!(
            guard_command(
                "Merci **beaucoup**.",
                "Mets beaucoup en gras.",
                Some("Merci beaucoup.")
            ),
            "Merci **beaucoup**."
        );
        assert_eq!(
            guard_command("Un **mot**.", "Corrige.", Some("Un **mot**.")),
            "Un **mot**."
        );
        // Un prompt écrit au curseur (sans sélection) : rien à comparer.
        assert_eq!(
            guard_command("# A\n\n## Tâche\n- Rien", "Écris un prompt.", None),
            "# A\n\n## Tâche\n- Rien"
        );
    }

    #[test]
    fn plain_text_is_kept() {
        assert_eq!(sanitize("On se voit mardi."), "On se voit mardi.");
    }

    #[test]
    fn markdown_emphasis_and_blank_lines_are_removed() {
        assert_eq!(
            sanitize("\n\n**On se voit mardi.**\n\n\n\nÀ demain.\n"),
            "On se voit mardi.\n\nÀ demain."
        );
    }

    #[test]
    fn a_command_answer_keeps_its_markdown() {
        assert_eq!(
            sanitize_command(
                "<think>x</think>\n# Rôle\n\n- **Tâche** : résumer\n\n\n- Format : liste"
            ),
            "# Rôle\n\n- **Tâche** : résumer\n\n- Format : liste"
        );
    }

    #[test]
    fn a_cleanup_loses_an_introduction_line() {
        assert_eq!(
            sanitize("D'accord, voici la phrase reformulée avec une ponctuation correcte :\nOn se voit mardi."),
            "On se voit mardi."
        );
        assert_eq!(
            sanitize("Voici la liste :\n- pain\n- lait"),
            "Voici la liste :\n- pain\n- lait"
        );
    }

    #[test]
    fn a_command_answer_loses_its_introduction_and_fence() {
        assert_eq!(
            sanitize_command(
                "Voici une version adaptée en prompt pour une intelligence artificielle :\n\n# Rôle\n- Tâche"
            ),
            "# Rôle\n- Tâche"
        );
        assert_eq!(
            sanitize_command("```markdown\n# Rôle\n- Tâche\n```"),
            "# Rôle\n- Tâche"
        );
        // Une première ligne qui fait partie du texte reste.
        assert_eq!(
            sanitize_command("Voici mes horaires :\n- lundi 9 h"),
            "Voici mes horaires :\n- lundi 9 h"
        );
        assert_eq!(sanitize_command("Voici :"), "Voici :");
        // Un bloc de code à l'intérieur du texte reste.
        assert_eq!(
            sanitize_command("Lance :\n```\nnpm test\n```"),
            "Lance :\n```\nnpm test\n```"
        );
    }

    #[test]
    fn a_leading_reasoning_block_is_dropped() {
        assert_eq!(sanitize("<think>bof</think>\nBonjour."), "Bonjour.");
        assert_eq!(sanitize("<think>jamais fermé"), "<think>jamais fermé");
    }

    #[test]
    fn echoed_tags_and_wrapping_quotes_are_dropped() {
        assert_eq!(sanitize("<dictee>Bonjour.</dictee>"), "Bonjour.");
        assert_eq!(sanitize("« Bonjour. »"), "Bonjour.");
        assert_eq!(sanitize("\"Bonjour.\""), "Bonjour.");
        // Les guillemets qui font partie du texte restent.
        assert_eq!(
            sanitize("\"Oui\", dit-il, \"demain\""),
            "\"Oui\", dit-il, \"demain\""
        );
    }

    #[test]
    fn invisible_characters_are_removed() {
        assert_eq!(sanitize("Bon\u{200B}jour\u{FEFF}"), "Bonjour");
    }

    #[test]
    fn a_faithful_cleanup_is_plausible() {
        assert!(is_plausible_cleanup(
            "euh on se voit lundi non plutôt mardi à dix heures",
            "On se voit mardi à 10 h."
        ));
        assert!(is_plausible_cleanup("ok", "OK."));
    }

    #[test]
    fn an_answer_to_a_dictated_question_is_rejected() {
        let input = "est-ce que tu peux me rappeler demain";
        let answer = "Bien sûr ! Je vous rappellerai demain sans faute. N'hésitez pas à me \
                      préciser l'heure qui vous convient le mieux, je m'adapterai.";
        assert!(!is_plausible_cleanup(input, answer));
    }

    #[test]
    fn an_empty_or_truncated_result_is_rejected() {
        let input = "a".repeat(400);
        assert!(!is_plausible_cleanup(&input, ""));
        assert!(!is_plausible_cleanup(&input, "Ok."));
    }
}
