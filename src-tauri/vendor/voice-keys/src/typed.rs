//! Voice patch : les caractères tapés autour du curseur, pour les éditeurs qui
//! n'exposent pas leur curseur (ONLYOFFICE, VS Code). Alimenté par les hooks clavier et
//! souris, amorcé par l'application après un collage. Gardé en mémoire seulement, quelques
//! dizaines de caractères au plus, jamais écrit nulle part.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Nombre de caractères gardés de chaque côté : assez pour quelques corrections.
const KEEP: usize = 64;

/// Ce qu'un appui de touche ou un clic fait au texte autour du curseur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typing {
    /// Un caractère tapé au curseur.
    Char(char),
    /// Retour arrière : le caractère avant le curseur disparaît.
    Backspace,
    /// Suppr : le caractère après le curseur disparaît.
    Delete,
    /// La flèche gauche : un caractère en arrière.
    Left,
    /// La flèche droite : un caractère en avant.
    Right,
    /// Le curseur a bougé, ou le texte a changé d'une façon inconnue (clic, Début,
    /// raccourci, sélection) : ce qui entoure le curseur est inconnu.
    Moved,
    /// Rien ne change autour du curseur (Échap, une touche morte…).
    Unchanged,
}

/// Les caractères connus autour du curseur, et la fenêtre où ils ont été tapés :
/// une autre fenêtre au premier plan les rend sans objet.
#[derive(Debug)]
struct Around {
    /// La fenêtre au premier plan à laquelle appartiennent les caractères.
    window: isize,
    /// Avant le curseur, le plus proche en dernier.
    before: Vec<char>,
    /// Après le curseur, le plus proche en premier ; seulement ce que les flèches ont parcouru.
    after: Vec<char>,
}

static AROUND: Mutex<Around> = Mutex::new(Around {
    window: 0,
    before: Vec::new(),
    after: Vec::new(),
});
/// Indique si un hook clavier alimente `AROUND` ; sans lui, il deviendrait périmé.
static TRACKING: AtomicBool = AtomicBool::new(false);

fn around() -> MutexGuard<'static, Around> {
    AROUND.lock().unwrap_or_else(PoisonError::into_inner)
}

fn apply(around: &mut Around, typing: Typing) {
    let Around { before, after, .. } = around;
    match typing {
        Typing::Char(c) => {
            if before.len() >= KEEP {
                before.remove(0);
            }
            before.push(c);
        }
        Typing::Backspace => {
            before.pop();
        }
        Typing::Delete => {
            if !after.is_empty() {
                after.remove(0);
            }
        }
        Typing::Left => match before.pop() {
            Some(c) => {
                after.insert(0, c);
                after.truncate(KEEP);
            }
            None => after.clear(),
        },
        Typing::Right => {
            if after.is_empty() {
                before.clear();
            } else {
                before.push(after.remove(0));
            }
        }
        Typing::Moved => {
            before.clear();
            after.clear();
        }
        Typing::Unchanged => {}
    }
}

/// Note ce qu'un appui de touche ou un clic a fait dans `window` (la fenêtre au premier
/// plan) : taper dans une autre fenêtre repart d'un relevé vierge.
pub(crate) fn note(typing: Typing, window: isize) {
    if typing == Typing::Unchanged {
        return;
    }
    let mut around = around();
    if around.window != window {
        around.window = window;
        apply(&mut around, Typing::Moved);
    }
    apply(&mut around, typing);
}

/// Un hook clavier est installé et alimente le suivi.
pub(crate) fn start_tracking() {
    TRACKING.store(true, Ordering::Relaxed);
}

/// L'application vient de placer au curseur de `window` un texte qui se termine par `last`
/// (`None` : fin inconnue).
pub fn seed_cursor(last: Option<char>, window: isize) {
    let mut around = around();
    around.window = window;
    around.before.clear();
    around.after.clear();
    if let Some(last) = last {
        around.before.push(last);
    }
}

/// L'application a déplacé le curseur ou changé le texte d'une façon que les hooks ne peuvent
/// pas suivre.
pub fn forget_cursor() {
    apply(&mut around(), Typing::Moved);
}

/// Le caractère juste avant le curseur de `window`, quand les touches tapées là
/// depuis que l'application l'y a placé permettent de le savoir ; `None` si inconnu.
pub fn before_cursor(window: isize) -> Option<char> {
    if !TRACKING.load(Ordering::Relaxed) {
        return None;
    }
    let around = around();
    if around.window != window {
        return None;
    }
    around.before.last().copied()
}

#[cfg(test)]
mod tests {
    use super::{apply, Around, Typing};

    fn run(start: &[char], typing: &[Typing]) -> Option<char> {
        let mut around = Around {
            window: 0,
            before: start.to_vec(),
            after: Vec::new(),
        };
        for &t in typing {
            apply(&mut around, t);
        }
        around.before.last().copied()
    }

    #[test]
    fn follows_typing_backspace_and_moves() {
        use Typing::{Backspace, Char, Moved, Unchanged};
        assert_eq!(run(&[], &[Char('a'), Char('5')]), Some('5'));
        assert_eq!(run(&['.'], &[Char(' '), Char('x'), Backspace]), Some(' '));
        // Plus de retours arrière que de caractères connus : inconnu.
        assert_eq!(run(&['.'], &[Char('x'), Backspace, Backspace]), None);
        assert_eq!(run(&['.'], &[Char('x'), Moved]), None);
        assert_eq!(run(&['.'], &[Moved, Char('(')]), Some('('));
        assert_eq!(run(&['.'], &[Unchanged]), Some('.'));
    }

    #[test]
    fn follows_the_arrows_over_known_text() {
        use Typing::{Char, Delete, Left, Right};
        // « ab| » ← « a|b » → « ab| ».
        assert_eq!(run(&[], &[Char('a'), Char('b'), Left]), Some('a'));
        assert_eq!(run(&[], &[Char('a'), Char('b'), Left, Right]), Some('b'));
        // Une faute corrigée au milieu : « ax|c », ←, Retour arrière, « b », →.
        let fix = [
            Char('a'),
            Char('x'),
            Char('c'),
            Typing::Left,
            Typing::Backspace,
            Char('b'),
            Right,
        ];
        assert_eq!(run(&[], &fix), Some('c'));
        // Suppr prend le caractère suivant : « a|bc » → Suppr → → donne « ac| ».
        assert_eq!(
            run(
                &[],
                &[Char('a'), Char('b'), Char('c'), Left, Left, Delete, Right]
            ),
            Some('c')
        );
        // Au-delà de ce qui est connu : inconnu.
        assert_eq!(run(&['.'], &[Right]), None);
        assert_eq!(run(&['.'], &[Left, Left, Right]), None);
    }

    #[test]
    fn another_window_knows_nothing() {
        super::seed_cursor(Some('.'), 1);
        super::note(Typing::Char('a'), 1);
        // Le suivi est coupé tant qu'aucun hook ne tourne : on l'active pour ce test.
        super::start_tracking();
        assert_eq!(super::before_cursor(1), Some('a'));
        assert_eq!(super::before_cursor(2), None);
        super::note(Typing::Char('('), 2);
        assert_eq!(super::before_cursor(2), Some('('));
        assert_eq!(super::before_cursor(1), None);
    }

    #[test]
    fn keeps_a_bounded_history() {
        let mut around = Around {
            window: 0,
            before: Vec::new(),
            after: Vec::new(),
        };
        for _ in 0..200 {
            apply(&mut around, Typing::Char('a'));
        }
        assert_eq!(around.before.len(), super::KEEP);
    }
}
