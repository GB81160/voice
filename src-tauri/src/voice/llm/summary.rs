//! Résumé de réunion par le LLM local.
//!
//! La transcription (une ligne `[mm:ss]` par segment) est résumée en une seule
//! requête quand elle tient dans le contexte du serveur ([`CONTEXT_SIZE`] tokens pour
//! le prompt et la réponse ensemble, `-np 1`). Une plus longue est découpée en
//! parties sur des fins de ligne, chaque partie est résumée, et les résumés partiels
//! sont fusionnés avec un second prompt qui garde le même modèle de document. Chaque
//! réponse est ensuite reconstruite sur le modèle fixe : « Décisions », « Actions »,
//! « Points ouverts », dans cet ordre, « Aucune » pour une rubrique vide.
//!
//! Rien du texte de la réunion n'atteint les logs : seulement des comptes et des durées.

use super::manager::LlmManager;
use super::output;
use super::prompt;
use super::server::CONTEXT_SIZE;
use super::LlmError;
use std::time::{Duration, Instant};

/// Les rubriques du modèle de document, dans l'ordre.
pub const RUBRICS: [&str; 3] = ["Décisions", "Actions", "Points ouverts"];
/// Contenu d'une rubrique où il n'y a rien.
pub const EMPTY_RUBRIC: &str = "Aucune";
/// Budget de réponse d'une requête de résumé ou de fusion. Un résumé fait quelques
/// centaines de tokens ; la marge évite de couper un modèle bavard.
pub const SUMMARY_MAX_TOKENS: u32 = 1536;
/// Délai d'une requête : environ 5 000 tokens de prompt plus la réponse.
pub const SUMMARY_TIMEOUT: Duration = Duration::from_secs(180);
/// Tokens du template de chat, l'en-tête de partie et les balises autour du texte.
const CONTEXT_MARGIN: usize = 512;
/// Plancher du budget d'entrée, au cas où les constantes ci-dessus mangeraient un jour
/// tout le contexte.
const MIN_INPUT_BUDGET: usize = 1024;
/// Tokens estimés des balises `<resume>` autour d'un résumé partiel.
const WRAP_COST: usize = 16;

/// Coût d'un caractère en millièmes de token. Mesuré avec
/// `llama-tokenize` (build b12951) sur un texte de réunion en français : Ministral 3 8B,
/// le plus coûteux du catalogue, demande 1 token pour 4,1 caractères de
/// prose et 1 token par chiffre (`[12:34]` coûte environ 6 tokens). Compter
/// chaque chiffre et signe de ponctuation ASCII comme un token et tout autre
/// caractère comme 0,3 token surestime la prose d'environ 30 %.
fn char_cost(c: char) -> usize {
    if c.is_ascii_digit() || c.is_ascii_punctuation() {
        1000
    } else {
        300
    }
}

/// Estimation prudente des tokens de `text` (voir [`char_cost`]).
#[must_use]
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().map(char_cost).sum::<usize>().div_ceil(1000)
}

/// Tokens estimés restant pour le texte d'une requête dont le prompt système est
/// `system_prompt`, une fois la réponse et une marge mises de côté.
#[must_use]
pub fn input_budget(system_prompt: &str) -> usize {
    let context = usize::try_from(CONTEXT_SIZE).unwrap_or(usize::MAX);
    let answer = usize::try_from(SUMMARY_MAX_TOKENS).unwrap_or(usize::MAX);
    context
        .saturating_sub(answer)
        .saturating_sub(estimate_tokens(system_prompt))
        .saturating_sub(CONTEXT_MARGIN)
        .max(MIN_INPUT_BUDGET)
}

/// Tokens estimés d'une ligne de transcription et de son saut de ligne.
fn line_cost(line: &str) -> usize {
    estimate_tokens(line) + 1
}

/// Découpe `transcript` en parties d'au plus `budget` tokens estimés, dans
/// l'ordre. Les parties finissent sur une fin de ligne ; les lignes vides sont retirées. Seule
/// une ligne unique plus longue que le budget (jamais le cas pour un segment de 30 s) est coupée,
/// entre deux mots.
#[must_use]
pub fn split_transcript(transcript: &str, budget: usize) -> Vec<String> {
    let budget = budget.max(2);
    let mut pieces: Vec<&str> = Vec::new();
    for line in transcript.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line_cost(line) <= budget {
            pieces.push(line);
        } else {
            pieces.extend(split_long_line(line, budget - 1));
        }
    }
    pack(pieces, |piece| line_cost(piece), budget)
        .into_iter()
        .map(|group| group.join("\n"))
        .collect()
}

/// Coupe une ligne en morceaux d'au plus `max_tokens` tokens estimés, au
/// dernier espace qui tient, ou n'importe où pour une suite de texte sans espaces.
fn split_long_line(line: &str, max_tokens: usize) -> Vec<&str> {
    let limit = max_tokens.max(1) * 1000;
    let mut pieces = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let mut cost = 0;
        let mut end = rest.len();
        let mut last_space = None;
        for (i, c) in rest.char_indices() {
            cost += char_cost(c);
            if cost > limit {
                end = i;
                break;
            }
            if c.is_whitespace() {
                last_space = Some(i);
            }
        }
        if end == rest.len() {
            pieces.push(rest);
            break;
        }
        // `limit` couvre au moins un caractère, donc `end > 0`, et `rest`
        // commence par autre chose qu'un espace, donc un espace trouvé est après 0.
        let cut = last_space.filter(|&space| space > 0).unwrap_or(end);
        let (piece, tail) = rest.split_at(cut);
        pieces.push(piece.trim_end());
        rest = tail.trim_start();
    }
    pieces
}

/// Regroupe `items` dans l'ordre, chaque groupe coûtant au plus `budget` (un élément
/// qui coûte à lui seul plus que le budget forme son propre groupe).
fn pack<T>(items: Vec<T>, cost: impl Fn(&T) -> usize, budget: usize) -> Vec<Vec<T>> {
    let mut groups = Vec::new();
    let mut current = Vec::new();
    let mut used = 0;
    for item in items {
        let item_cost = cost(&item);
        if !current.is_empty() && used + item_cost > budget {
            groups.push(std::mem::take(&mut current));
            used = 0;
        }
        used += item_cost;
        current.push(item);
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

/// Regroupe des résumés partiels pour un tour de fusion, dans l'ordre. Quand chacun
/// remplit le budget à lui seul, ils vont deux par deux pour que chaque tour fusionne
/// quelque chose et que les tours se terminent.
fn merge_groups<T>(items: Vec<T>, cost: impl Fn(&T) -> usize, budget: usize) -> Vec<Vec<T>> {
    let groups = pack(items, cost, budget);
    if groups.len() < 2 || groups.iter().any(|group| group.len() > 1) {
        return groups;
    }
    let mut pairs = Vec::with_capacity(groups.len().div_ceil(2));
    let mut items = groups.into_iter().flatten();
    while let Some(first) = items.next() {
        let mut pair = vec![first];
        pair.extend(items.next());
        pairs.push(pair);
    }
    pairs
}

/// Graphies acceptées pour chaque titre de rubrique, normalisées (minuscules, sans accent).
const RUBRIC_NAMES: [(&str, usize); 16] = [
    ("decisions", 0),
    ("decision", 0),
    ("decisions prises", 0),
    ("actions", 1),
    ("action", 1),
    ("actions a mener", 1),
    ("actions a faire", 1),
    ("taches", 1),
    ("prochaines etapes", 1),
    ("points ouverts", 2),
    ("point ouvert", 2),
    ("questions ouvertes", 2),
    ("points en suspens", 2),
    ("points en attente", 2),
    ("points a trancher", 2),
    ("questions en suspens", 2),
];

/// Ce qu'un modèle écrit pour une rubrique vide, normalisé, sans point final.
const EMPTY_MARKERS: [&str; 12] = [
    "aucune",
    "aucun",
    "neant",
    "rien",
    "rien a signaler",
    "non precise",
    "aucune decision",
    "aucune decision prise",
    "aucune action",
    "aucun point ouvert",
    "pas de decision",
    "pas d'action",
];

/// Reconstruit la réponse d'un modèle sur le modèle fixe : les trois rubriques dans
/// l'ordre, une ligne `- ` par élément, « Aucune » pour une rubrique vide ou
/// absente. Retirés : un bloc de raisonnement, une introduction ou un titre avant la
/// première rubrique, les autres sections, la prose après la liste d'une rubrique (une
/// conclusion), le gras. `None` quand aucune rubrique n'est reconnue : la
/// réponse n'a pas suivi le modèle et rien ne peut être trié.
#[must_use]
pub fn normalize_summary(raw: &str) -> Option<String> {
    let text = output::sanitize_command(raw);
    let mut rubrics: [Vec<String>; 3] = Default::default();
    let mut seen = [false; 3];
    let mut current: Option<usize> = None;
    let mut listed = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(heading) = heading(line) {
            current = match heading {
                Heading::Rubric(index) => {
                    seen[index] = true;
                    Some(index)
                }
                Heading::Other => None,
            };
            listed = false;
            continue;
        }
        let Some(index) = current else { continue };
        let (is_item, content) = list_item(line);
        if !is_item && listed {
            continue;
        }
        let content = content.replace("**", "").replace("__", "");
        let content = if index == 1 {
            strip_who_label(content.trim())
        } else {
            content.trim()
        };
        if content.is_empty() || is_empty_marker(content) {
            continue;
        }
        listed |= is_item;
        if !rubrics[index].iter().any(|known| known == content) {
            rubrics[index].push(content.to_owned());
        }
    }
    if !seen.iter().any(|&s| s) {
        return None;
    }
    for (name, _) in RUBRICS.iter().zip(seen).filter(|(_, s)| !s) {
        tracing::debug!(
            rubric = *name,
            "résumé de réunion : rubrique absente ajoutée"
        );
    }
    Some(render(&rubrics))
}

/// Le modèle de document rempli avec `rubrics`.
fn render(rubrics: &[Vec<String>; 3]) -> String {
    RUBRICS
        .iter()
        .zip(rubrics)
        .map(|(name, items)| {
            let body = if items.is_empty() {
                EMPTY_RUBRIC.to_owned()
            } else {
                items
                    .iter()
                    .map(|item| format!("- {item}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            format!("## {name}\n{body}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Le résumé d'une réunion où rien n'a été dit.
#[must_use]
pub fn empty_summary() -> String {
    render(&Default::default())
}

/// Une ligne de titre de la réponse d'un modèle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heading {
    /// L'une des [`RUBRICS`], par index.
    Rubric(usize),
    /// Toute autre section : son contenu est retiré.
    Other,
}

/// Le titre qu'est `line` (une ligne `#`, une ligne en gras, ou un nom de rubrique
/// seul), ou `None` pour une ligne de contenu.
fn heading(line: &str) -> Option<Heading> {
    if list_item(line).0 {
        return None;
    }
    let hashed = line.starts_with('#');
    let name = line.trim_start_matches('#').trim();
    let bold = name.len() > 4
        && ((name.starts_with("**") && name.ends_with("**"))
            || (name.starts_with("__") && name.ends_with("__")));
    let name = name
        .trim_matches(|c| c == '*' || c == '_')
        .trim()
        .trim_end_matches(':')
        .trim()
        .trim_matches(|c| c == '*' || c == '_')
        .trim();
    let folded = fold(name);
    match RUBRIC_NAMES
        .iter()
        .find(|(spelling, _)| folded == *spelling)
    {
        Some(&(_, index)) => Some(Heading::Rubric(index)),
        None => (hashed || bold).then_some(Heading::Other),
    }
}

/// Indique si `line` est un élément de liste, et son texte sans la puce.
fn list_item(line: &str) -> (bool, &str) {
    for marker in ["- ", "* ", "• ", "– "] {
        if let Some(rest) = line.strip_prefix(marker) {
            return (true, rest.trim());
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        // Chiffres ASCII : `digits` est aussi un décalage en octets.
        let rest = &line[digits..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return (true, rest.trim());
        }
    }
    (false, line)
}

/// Retire l'étiquette « Qui : » qu'un modèle recopie depuis le format des actions
/// (« Qui : Karim : relancer… » devient « Karim : relancer… »).
fn strip_who_label(action: &str) -> &str {
    for label in ["Qui :", "Qui:", "qui :", "qui:"] {
        if let Some(rest) = action.strip_prefix(label) {
            return rest.trim_start();
        }
    }
    action
}

fn is_empty_marker(content: &str) -> bool {
    let folded = fold(content);
    let folded = folded.trim_end_matches(['.', '!']).trim();
    EMPTY_MARKERS.contains(&folded)
}

/// En minuscules, sans accents français.
fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            '’' => '\'',
            _ => c,
        })
        .collect()
}

/// Résume une partie de la transcription (ou la transcription entière).
async fn summarize_part(
    manager: &LlmManager,
    text: &str,
    part: Option<(usize, usize)>,
) -> Result<String, LlmError> {
    let messages = prompt::meeting_summary_messages(text, part);
    let answer = manager
        .chat(&messages, SUMMARY_MAX_TOKENS, SUMMARY_TIMEOUT)
        .await?;
    normalize_summary(&answer).ok_or(LlmError::BadResponse)
}

/// Une seule requête pour une partie unique ; sinon une par partie, puis la fusion.
async fn summarize_parts(manager: &LlmManager, parts: &[String]) -> Result<String, LlmError> {
    if let [whole] = parts {
        return summarize_part(manager, whole, None).await;
    }
    let count = parts.len();
    let mut partials = Vec::with_capacity(count);
    for (index, part) in parts.iter().enumerate() {
        partials.push(summarize_part(manager, part, Some((index + 1, count))).await?);
    }
    merge(manager, partials).await
}

/// Fusionne des résumés partiels, donnés dans l'ordre de la réunion, en un seul.
async fn merge(manager: &LlmManager, mut partials: Vec<String>) -> Result<String, LlmError> {
    let budget = input_budget(prompt::meeting_merge_system_prompt());
    while partials.len() > 1 {
        let groups = merge_groups(partials, |p| estimate_tokens(p) + WRAP_COST, budget);
        tracing::debug!(
            groups = groups.len(),
            "résumé de réunion : fusion des parties"
        );
        let mut merged = Vec::with_capacity(groups.len());
        for group in groups {
            if group.len() == 1 {
                merged.extend(group);
                continue;
            }
            let messages = prompt::meeting_merge_messages(&group);
            let answer = manager
                .chat(&messages, SUMMARY_MAX_TOKENS, SUMMARY_TIMEOUT)
                .await?;
            merged.push(normalize_summary(&answer).ok_or(LlmError::BadResponse)?);
        }
        partials = merged;
    }
    partials.into_iter().next().ok_or(LlmError::Empty)
}

/// Résumé en français sur le modèle fixe (décisions, actions avec qui, quoi
/// et quand, points ouverts). Découpe la transcription en parties et fusionne leurs
/// résumés quand elle est plus longue que le contexte du LLM.
///
/// `transcript` : les segments dans l'ordre, un par ligne, préfixés par
/// `[mm:ss]` (ou `[h:mm:ss]`). Une transcription vide reçoit le modèle vide
/// sans appeler le LLM.
///
/// # Errors
/// Quand le LLM ne peut pas démarrer, qu'une requête échoue, expire ou est coupée à
/// [`SUMMARY_MAX_TOKENS`], ou qu'une réponse n'a aucune des trois rubriques.
pub async fn summarize_meeting(manager: &LlmManager, transcript: &str) -> Result<String, LlmError> {
    let parts = split_transcript(
        transcript,
        input_budget(prompt::meeting_summary_system_prompt()),
    );
    let count = parts.len();
    if count == 0 {
        return Ok(empty_summary());
    }
    let started = Instant::now();
    tracing::info!(parts = count, "résumé de réunion lancé");
    let summary = summarize_parts(manager, &parts).await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match &summary {
        Ok(_) => tracing::info!(parts = count, elapsed_ms, "résumé de réunion prêt"),
        Err(error) => {
            tracing::warn!(%error, parts = count, elapsed_ms, "résumé de réunion impossible");
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Discussion sans rapport d'un comité de pilotage, sans noms d'intervenants. Les
    /// six premières lignes et `DECISION_HOSTING` sont le texte mesuré avec
    /// `llama-tokenize` (546 tokens avec Ministral 3 8B).
    const FILLER: [&str; 24] = [
        "Bonjour à tous, merci d'être là. On a une heure devant nous, l'idée c'est de faire le point sur la refonte du site de la mairie, de voir où on en est sur l'hébergement, sur le budget, et de se répartir le travail pour les semaines qui viennent. Je propose qu'on commence par un petit tour de table rapide sur ce qui a avancé depuis la dernière fois.",
        "Alors de mon côté, j'ai regardé les statistiques de l'ancien site. Il y a à peu près trois mille visites par mois, et la moitié arrive sur la page des horaires de la mairie et sur l'état civil. Le reste, c'est surtout l'agenda des manifestations et les menus de la cantine. Donc il faudra que ces pages-là soient faciles à trouver dès la page d'accueil.",
        "Oui, et sur mobile c'est vraiment catastrophique aujourd'hui. Les gens nous le disent à l'accueil, ils n'arrivent pas à télécharger les formulaires depuis leur téléphone. Le menu se replie mal, les documents PDF s'ouvrent en tout petit. Ça, c'est vraiment la première chose à corriger, avant même de parler de graphisme ou de couleurs.",
        "Sur le graphisme justement, les élus ont vu les premières pistes la semaine dernière. Ils aiment bien la version avec les photos du centre historique et le bleu un peu plus soutenu. Par contre ils trouvent que les pictogrammes font un peu trop enfantins, donc il faudra sans doute les retravailler, mais ce n'est pas bloquant pour avancer sur le reste.",
        "Sur l'hébergement, on avait trois propositions sur la table. L'hébergeur actuel, qui est assez cher et dont le support répond en anglais, un gros hébergeur national, et Nuvelhost qui est basé en Normandie. J'ai comparé les trois offres, les sauvegardes, le support et le prix sur trois ans, et le tableau est dans le dossier partagé.",
        "Moi ce qui m'importe, c'est que les données restent en France et qu'on ait quelqu'un au téléphone en cas de problème un vendredi soir. Le dernier incident, on a attendu deux jours une réponse. Les trois proposent des sauvegardes quotidiennes, mais seul Nuvelhost propose une restauration accompagnée sans surcoût.",
        "Pour les photos, on a le fonds du service communication, mais beaucoup datent d'il y a dix ans. Il y a des vues du marché couvert où on voit encore l'ancien parking. Ce serait bien d'organiser une petite séance photo au printemps, quand les platanes ont des feuilles, plutôt que de mettre des photos d'hiver un peu tristes.",
        "Concernant l'annuaire des associations, aujourd'hui c'est une page unique, très longue, mise à jour à la main. On en a à peu près cent vingt. L'idée serait que chaque association puisse mettre à jour sa propre fiche, avec un contact, un lien et quelques photos, et que la mairie valide avant publication pour éviter les mauvaises surprises.",
        "Attention quand même à la charge de travail que ça représente pour la validation. Si on a cent vingt associations qui modifient leur fiche régulièrement, il faut quelqu'un pour relire. Ce n'est pas énorme, mais il faut le prévoir dans l'organisation du service, sinon les fiches vont rester en attente pendant des semaines et les associations vont râler.",
        "Pour la newsletter, aujourd'hui on l'envoie depuis un outil gratuit avec la publicité en bas du mail, ce n'est pas très sérieux pour une mairie. On a un peu plus de huit cents inscrits. Il faudrait voir si on peut l'intégrer au nouveau site, avec un formulaire d'inscription propre et une désinscription en un clic.",
        "Sur la newsletter je suis plutôt d'accord, mais on va peut-être garder ça pour une deuxième phase. Si on veut tout faire en même temps, on ne tiendra jamais les délais. Concentrons-nous déjà sur les démarches, l'agenda et l'annuaire, et on reviendra sur la newsletter une fois le site en ligne.",
        "L'agenda, justement, c'est un vrai sujet. Aujourd'hui les événements sont saisis à trois endroits différents : sur le site, sur la page Facebook et sur le panneau lumineux de la place. Si on pouvait saisir une seule fois et diffuser partout, ça ferait gagner un temps fou à l'accueil, qui passe des heures là-dessus.",
        "Pour le panneau lumineux, je ne suis pas sûr que ce soit possible, c'est un vieux matériel avec son propre logiciel. Mais pour Facebook, il y a des solutions. On peut au moins générer automatiquement un visuel et un texte à partir de la fiche de l'événement, et l'agent n'aurait plus qu'à publier.",
        "Il faut aussi penser aux comptes rendus du conseil municipal. Aujourd'hui on les met en ligne en PDF, mais ils ne sont pas lisibles par les logiciels de lecture d'écran. Ça pose un vrai problème pour les personnes malvoyantes, et on a déjà eu une remarque d'un administré là-dessus l'année dernière.",
        "Sur la question des formulaires en ligne, il y en a une quinzaine : inscription à la cantine, demande de salle, signalement sur la voirie, et cetera. Certains sont encore des PDF à imprimer et à déposer en mairie. L'objectif, c'est qu'au moins les cinq plus utilisés soient remplissables directement en ligne dès l'ouverture du site.",
        "Pour les signalements voirie, on avait parlé de permettre d'envoyer une photo et une localisation. Les services techniques sont très demandeurs. Par contre, il faut que ça arrive dans une boîte mail dédiée et pas dans la boîte générale de la mairie, sinon ça va se perdre au milieu du reste.",
        "Sur le calendrier général, on vise toujours une mise en ligne au printemps. La période des vœux est passée, donc on n'est pas contraint par ça. Le plus important, c'est que le site soit en ligne avant les inscriptions scolaires, parce que c'est le moment où on a le plus de trafic et le plus d'appels.",
        "Je rappelle que l'ancien site restera accessible pendant la migration. On ne coupe rien tant que le nouveau n'est pas validé. Et il faudra prévoir les redirections des anciennes adresses, parce que beaucoup de gens ont mis les pages des horaires et de la cantine dans leurs favoris, et on ne veut pas qu'ils tombent sur une page d'erreur.",
        "Pour les contenus, on a fait un premier inventaire : environ deux cent cinquante pages, dont une bonne partie est obsolète. Il y a des pages sur des événements de deux mille quinze, des tarifs qui ne sont plus à jour. Il faudra faire le tri, et je pense qu'on peut supprimer au moins la moitié sans que personne ne s'en rende compte.",
        "Il y a aussi la question de la formation des agents. Une fois le site en ligne, ce sont eux qui vont le faire vivre. Il faut prévoir une demi-journée de formation, avec un petit guide écrit, parce que les gens oublient vite si on ne pratique pas tout de suite. Et il faut que ce soit concret, sur leurs vraies pages.",
        "Est-ce qu'on a une idée de la maintenance après la mise en ligne ? Les mises à jour, la sécurité, les sauvegardes. Je ne voudrais pas qu'on se retrouve dans deux ans avec un site qui n'a jamais été mis à jour, comme l'ancien. Il faut qu'il y ait un contrat clair, avec un nombre d'heures par an.",
        "Oui, la maintenance est prévue dans le devis, avec un forfait annuel. Ça comprend les mises à jour mensuelles, la surveillance et une petite enveloppe d'heures pour les modifications. Si on dépasse, c'est facturé à part, mais on sera prévenus avant. Je vous enverrai le détail, c'est dans l'annexe de la proposition.",
        "Petit point sur le nom de domaine : il est au nom de l'ancien prestataire. Il faut absolument qu'on le récupère au nom de la commune avant de basculer, sinon on est coincés. Normalement c'est une simple procédure de transfert, mais il faut leur demander le code, et ils ne sont pas toujours très réactifs.",
        "Bon, je crois qu'on a fait le tour des sujets techniques. Il reste un peu de temps, est-ce que quelqu'un veut revenir sur un point ? Sinon je propose qu'on récapitule rapidement qui fait quoi, pour que tout le monde reparte avec ses tâches et qu'on ne se pose pas la question dans quinze jours.",
    ];
    const DECISION_HOSTING: &str = "Bon, sur l'hébergement, je crois qu'on est tous d'accord. On part sur Nuvelhost, c'est validé, on n'y revient plus. Je préviendrai l'hébergeur actuel que le contrat ne sera pas renouvelé.";
    const DECISION_BUDGET: &str = "Pour le budget, c'est arrêté : 4 800 euros hors taxes pour la refonte, maintenance de la première année comprise. Les élus ont donné leur accord hier soir, donc on ne dépassera pas cette enveloppe.";
    const ACTION_MOCKUP: &str = "Sophie Martin, tu peux nous envoyer la maquette de la page d'accueil avant le vendredi 12 décembre ? Oui, pas de souci, je l'envoie à tout le monde le 12 décembre au plus tard.";
    const ACTION_PRINTER: &str = "Karim, toi tu relances l'imprimeur pour les nouveaux flyers de la médiathèque, il nous faut une réponse d'ici le 18 décembre. D'accord, je m'en occupe.";
    const ACTION_CONTENT: &str = "Et Thomas, tu prépares la liste des contenus à migrer depuis l'ancien site, avec ce qu'on garde et ce qu'on supprime. Ça marche, je m'en charge.";
    const OPEN_AUDIT: &str = "Dernière chose, l'audit d'accessibilité RGAA. Est-ce qu'on le confie à un prestataire externe ou est-ce qu'on le fait en interne ? On n'a pas tranché, il faut attendre l'avis du service juridique sur l'obligation légale. On en reparlera à la prochaine réunion.";
    /// Mesuré : 52 tokens Ministral (chaque chiffre est un token).
    const DIGITS: &str = "Pour la séance du 3 février, il faudra 12 copies du dossier, 4 800 euros, 18 décembre 2026, 06 12 34 56 78.";

    fn stamp(seconds: usize) -> String {
        let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        if h > 0 {
            format!("[{h}:{m:02}:{s:02}]")
        } else {
            format!("[{m:02}:{s:02}]")
        }
    }

    /// Une ligne toutes les 30 s, comme les blocs de 30 s d'une réunion.
    fn timed(lines: &[&str]) -> String {
        lines
            .iter()
            .enumerate()
            .map(|(i, line)| format!("{} {line}", stamp(i * 30)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Environ 15 minutes (30 segments, environ 2 000 mots) : 2 décisions,
    /// 3 actions (dont une sans date), 1 point ouvert.
    fn short_meeting() -> String {
        let mut lines = FILLER[..6].to_vec();
        lines.push(DECISION_HOSTING);
        lines.extend(&FILLER[6..10]);
        lines.push(DECISION_BUDGET);
        lines.extend(&FILLER[10..20]);
        lines.push(OPEN_AUDIT);
        lines.extend(&FILLER[20..]);
        lines.extend([ACTION_MOCKUP, ACTION_PRINTER, ACTION_CONTENT]);
        timed(&lines)
    }

    /// Environ 37 minutes, les mêmes faits répartis sur les trois tiers.
    fn long_meeting() -> String {
        let mut lines = FILLER[..6].to_vec();
        lines.push(DECISION_HOSTING);
        lines.extend(&FILLER[6..23]);
        let mut middle: Vec<&str> = FILLER[1..23].iter().rev().copied().collect();
        middle.insert(8, ACTION_MOCKUP);
        middle.insert(16, OPEN_AUDIT);
        lines.extend(middle);
        lines.extend(&FILLER[1..10]);
        lines.push(DECISION_BUDGET);
        lines.extend(&FILLER[10..]);
        lines.extend([ACTION_PRINTER, ACTION_CONTENT]);
        timed(&lines)
    }

    fn lines_of(parts: &[String]) -> Vec<String> {
        parts
            .iter()
            .flat_map(|part| part.lines().map(str::to_owned))
            .collect()
    }

    #[test]
    fn the_estimate_covers_the_measured_ministral_counts() {
        let mut measured = FILLER[..6].to_vec();
        measured.push(DECISION_HOSTING);
        let prose = measured.join("\n");
        assert_eq!(prose.chars().count(), 2228);
        assert!(estimate_tokens(&prose) >= 546);
        // Pas absurdement prudent non plus : moins de 1,5 fois le compte réel.
        assert!(estimate_tokens(&prose) < 546 * 3 / 2);
        assert!(estimate_tokens(DIGITS) >= 52);
        assert!(estimate_tokens("[12:34] ") >= 6);
        assert_eq!(estimate_tokens(""), 0);
    }

    #[test]
    fn a_request_always_fits_the_server_context() {
        for system in [
            prompt::meeting_summary_system_prompt(),
            prompt::meeting_merge_system_prompt(),
        ] {
            let budget = input_budget(system);
            let total = budget
                + estimate_tokens(system)
                + usize::try_from(SUMMARY_MAX_TOKENS).unwrap()
                + CONTEXT_MARGIN;
            assert!(total <= usize::try_from(CONTEXT_SIZE).unwrap());
            // De la place pour au moins un quart d'heure de réunion par partie.
            assert!(budget > 4000, "{budget}");
        }
    }

    #[test]
    fn a_quarter_of_an_hour_fits_one_part_and_longer_meetings_are_cut() {
        let budget = input_budget(prompt::meeting_summary_system_prompt());
        assert_eq!(split_transcript(&short_meeting(), budget).len(), 1);
        let long = split_transcript(&long_meeting(), budget);
        assert!(long.len() >= 2, "{}", long.len());
        // Une heure fait environ 9 000 mots : une poignée de parties, pas des dizaines.
        let words_per_round = FILLER
            .iter()
            .map(|l| l.split_whitespace().count())
            .sum::<usize>();
        let rounds = 9000_usize.div_ceil(words_per_round);
        let hour: Vec<&str> = std::iter::repeat_n(FILLER, rounds).flatten().collect();
        let parts = split_transcript(&timed(&hour), budget).len();
        assert!((3..=6).contains(&parts), "{parts} parts for one hour");
    }

    #[test]
    fn parts_respect_the_budget_keep_lines_whole_and_in_order() {
        let transcript = long_meeting();
        let original: Vec<String> = transcript.lines().map(str::to_owned).collect();
        for budget in [300, 1000, 2500] {
            let parts = split_transcript(&transcript, budget);
            assert!(parts.len() > 1);
            for part in &parts {
                let cost: usize = part.lines().map(line_cost).sum();
                assert!(cost <= budget, "{cost} > {budget}");
            }
            // Mêmes lignes, entières, même ordre : rien de coupé, perdu ou déplacé.
            assert_eq!(lines_of(&parts), original);
        }
    }

    #[test]
    fn a_part_takes_as_many_lines_as_the_budget_allows() {
        let line = "[00:00] mot mot mot";
        let cost = line_cost(line);
        let transcript = [line; 5].join("\n");
        // Exactement deux lignes par partie, la dernière seule.
        let parts = split_transcript(&transcript, cost * 2);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], [line; 2].join("\n"));
        assert_eq!(parts[2], line);
        // Un token de moins que deux lignes : une ligne par partie.
        assert_eq!(split_transcript(&transcript, cost * 2 - 1).len(), 5);
    }

    #[test]
    fn blank_lines_and_blank_transcripts_are_dropped() {
        assert_eq!(split_transcript("", 1000), Vec::<String>::new());
        assert_eq!(split_transcript(" \n\n \r\n", 1000), Vec::<String>::new());
        assert_eq!(
            split_transcript("\n [00:00] Bonjour. \r\n\n[00:30] On commence.\n", 1000),
            vec!["[00:00] Bonjour.\n[00:30] On commence.".to_owned()]
        );
    }

    #[test]
    fn only_a_line_longer_than_the_budget_is_cut_between_words() {
        let long_line = format!("[00:00] {}", "réunion ".repeat(200));
        let transcript = format!("[00:00] Avant.\n{long_line}\n[01:40] Après.");
        let parts = split_transcript(&transcript, 100);
        for part in &parts {
            assert!(part.lines().map(line_cost).sum::<usize>() <= 100);
        }
        let joined = parts.join(" ");
        assert!(joined.starts_with("[00:00] Avant."));
        assert!(joined.ends_with("[01:40] Après."));
        assert_eq!(joined.matches("réunion").count(), 200);
        assert!(!joined.contains("réun ") && !joined.contains(" ion"));
        // Le texte sans espaces est coupé n'importe où, toujours dans le budget.
        let parts = split_transcript(&"x".repeat(1000), 50);
        assert_eq!(parts.concat(), "x".repeat(1000));
        assert!(parts.iter().all(|p| estimate_tokens(p) < 50));
    }

    #[test]
    fn merge_rounds_keep_the_order_and_always_progress() {
        let cost = |n: &usize| *n;
        assert_eq!(
            merge_groups(vec![1, 2, 3, 4], cost, 6),
            vec![vec![1, 2, 3], vec![4]]
        );
        // Chacun remplit le budget à lui seul : fusionnés deux par deux quand même.
        assert_eq!(
            merge_groups(vec![9, 9, 9], cost, 6),
            vec![vec![9, 9], vec![9]]
        );
        assert_eq!(merge_groups(vec![9], cost, 6), vec![vec![9]]);
    }

    #[test]
    fn a_complete_summary_is_kept() {
        let raw = "## Décisions\n- On part sur Nuvelhost.\n\n## Actions\n- Sophie : envoyer la maquette (quand : vendredi 12 décembre)\n\n## Points ouverts\n- Audit RGAA externe ou interne.";
        assert_eq!(normalize_summary(raw).unwrap(), raw);
    }

    #[test]
    fn a_missing_rubric_is_added_empty_in_its_place() {
        let raw = "## Actions\n- Karim : relancer l'imprimeur (quand : 18 décembre)";
        assert_eq!(
            normalize_summary(raw).unwrap(),
            "## Décisions\nAucune\n\n## Actions\n- Karim : relancer l'imprimeur (quand : 18 décembre)\n\n## Points ouverts\nAucune"
        );
    }

    #[test]
    fn rubrics_are_put_back_in_order() {
        let raw = "## Points ouverts\n- Audit.\n## Décisions\n- Nuvelhost.";
        assert_eq!(
            normalize_summary(raw).unwrap(),
            "## Décisions\n- Nuvelhost.\n\n## Actions\nAucune\n\n## Points ouverts\n- Audit."
        );
    }

    #[test]
    fn introduction_title_conclusion_reasoning_and_bold_are_dropped() {
        let raw = "<think>bon</think>\nVoici le résumé de la réunion :\n# Compte rendu du comité\n\n**Décisions :**\n1. **Hébergement** : Nuvelhost.\n\n### Actions\n* Thomas : liste des contenus (quand : non précisé)\n\nPoints ouverts :\n- Audit RGAA.\n\nEn résumé, la réunion a été productive.\n\n## Remarques\n- Bonne ambiance.";
        assert_eq!(
            normalize_summary(raw).unwrap(),
            "## Décisions\n- Hébergement : Nuvelhost.\n\n## Actions\n- Thomas : liste des contenus (quand : non précisé)\n\n## Points ouverts\n- Audit RGAA."
        );
    }

    #[test]
    fn empty_markers_become_the_template_word() {
        let raw = "## Décisions\nAucune décision.\n## Actions\n- Néant\n## Points ouverts\n- aucun point ouvert";
        assert_eq!(normalize_summary(raw).unwrap(), empty_summary());
        assert_eq!(
            empty_summary(),
            "## Décisions\nAucune\n\n## Actions\nAucune\n\n## Points ouverts\nAucune"
        );
        // Un vrai élément qui commence par « Aucun » reste.
        let raw = "## Décisions\n- Aucun recrutement avant mars.";
        assert!(normalize_summary(raw)
            .unwrap()
            .contains("- Aucun recrutement avant mars."));
    }

    #[test]
    fn prose_items_and_duplicates() {
        // Les éléments écrits en prose sont gardés comme éléments ; les doublons partent.
        let raw = "## Décisions\nLe budget est de 4 800 € HT.\nLe budget est de 4 800 € HT.\n## Actions\nAucune";
        assert!(normalize_summary(raw)
            .unwrap()
            .starts_with("## Décisions\n- Le budget est de 4 800 € HT.\n\n## Actions\nAucune"));
    }

    #[test]
    fn a_copied_who_label_is_dropped_from_actions_only() {
        let raw = "## Décisions\n- Qui : décide le conseil.\n## Actions\n- Qui : Karim : relancer l'imprimeur (quand : 18 décembre)\n- qui: Non précisé : commander les badges (quand : non précisé)";
        let summary = normalize_summary(raw).unwrap();
        assert!(summary.contains("\n- Karim : relancer l'imprimeur (quand : 18 décembre)\n"));
        assert!(summary.contains("\n- Non précisé : commander les badges (quand : non précisé)\n"));
        assert!(summary.contains("- Qui : décide le conseil."));
    }

    #[test]
    fn an_answer_without_any_rubric_is_rejected() {
        assert!(normalize_summary("La réunion a porté sur le site.\n- Nuvelhost").is_none());
        assert!(normalize_summary("").is_none());
    }

    #[test]
    fn a_blank_meeting_gets_the_empty_template_without_the_llm() {
        let manager = LlmManager::new(
            super::super::catalog::SearchRoots::default(),
            super::super::catalog::DEFAULT_LLM_MODEL_ID,
        );
        let summary = tauri::async_runtime::block_on(summarize_meeting(&manager, " \n "));
        assert_eq!(summary.unwrap(), empty_summary());
        // Avec du texte et sans serveur, l'erreur du LLM remonte.
        let summary = tauri::async_runtime::block_on(summarize_meeting(&manager, "[00:00] Oui."));
        assert!(matches!(summary, Err(LlmError::ServerMissing(_))));
        manager.shutdown();
    }

    /// Les parties de `summary` sous chaque titre de rubrique.
    fn rubric_bodies(summary: &str) -> Vec<String> {
        RUBRICS
            .iter()
            .map(|name| {
                let start = summary.find(&format!("## {name}\n")).unwrap() + name.len() + 4;
                let end = summary[start..]
                    .find("\n## ")
                    .map_or(summary.len(), |e| start + e);
                summary[start..end].trim().to_owned()
            })
            .collect()
    }

    /// Ce qu'un résumé de la réunion synthétique doit contenir ; les problèmes.
    fn check_summary(summary: &str) -> Vec<String> {
        let mut problems = Vec::new();
        let flat = summary.replace(['\u{202F}', '\u{A0}', ' '], "");
        for fact in [
            "Nuvelhost",
            "Sophie",
            "12décembre",
            "Karim",
            "18décembre",
            "Thomas",
            "RGAA",
            "4800",
        ] {
            if !flat.contains(fact) {
                problems.push(format!("{fact} absent"));
            }
        }
        let bodies = rubric_bodies(summary);
        for (name, body) in RUBRICS.iter().zip(&bodies) {
            if body == EMPTY_RUBRIC {
                problems.push(format!("rubrique {name} vide"));
            }
        }
        let thomas = bodies[1].lines().find(|l| l.contains("Thomas"));
        if !thomas.is_some_and(|l| fold(l).contains("non precis")) {
            problems.push(format!("action sans date de Thomas : {thomas:?}"));
        }
        problems
    }

    /// Vrai llama-server et modèle par défaut, une réunion d'un quart d'heure
    /// (une seule requête) et une plus longue (parties, puis fusion).
    /// `cargo test real_summary -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs llama-server and the GGUF in .cache"]
    fn real_summary_keeps_names_dates_and_rubrics() {
        let roots = super::super::catalog::SearchRoots::for_app(None, None);
        let manager = LlmManager::new(roots, super::super::catalog::DEFAULT_LLM_MODEL_ID);
        assert!(manager.is_available(), "llama-server or GGUF missing");
        manager.prewarm();
        let started = Instant::now();
        while manager.status().state != super::super::manager::LlmState::Ready {
            assert!(started.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("modèle chargé en {:.1} s", started.elapsed().as_secs_f32());
        let budget = input_budget(prompt::meeting_summary_system_prompt());
        let mut problems = Vec::new();
        for (name, transcript) in [("courte", short_meeting()), ("longue", long_meeting())] {
            let parts = split_transcript(&transcript, budget).len();
            let words = transcript.split_whitespace().count();
            let started = Instant::now();
            let summary = tauri::async_runtime::block_on(summarize_meeting(&manager, &transcript));
            let elapsed = started.elapsed().as_secs_f32();
            println!("=== réunion {name} : {words} mots, {parts} partie(s), {elapsed:.1} s ===");
            match summary {
                Ok(summary) => {
                    println!("{summary}\n");
                    problems.extend(
                        check_summary(&summary)
                            .into_iter()
                            .map(|p| format!("{name} : {p}")),
                    );
                }
                Err(error) => problems.push(format!("{name} : {error}")),
            }
        }
        manager.shutdown();
        assert!(problems.is_empty(), "{problems:#?}");
    }
}
