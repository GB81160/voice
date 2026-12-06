//! État partagé des écouteurs clavier propres à la plateforme

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crate::types::Hotkey;
use crate::types::{KeyEvent, Modifiers};

/// Raccourcis à bloquer quand ils se déclenchent
pub type BlockingHotkeys = Arc<Mutex<HashSet<Hotkey>>>;

/// Ordre canonique dans lequel la réconciliation émet les événements synthétiques
/// de relâchement des modificateurs.
pub const MODIFIER_RELEASE_ORDER: [Modifiers; 8] = [
    Modifiers::CMD_LEFT,
    Modifiers::CMD_RIGHT,
    Modifiers::SHIFT_LEFT,
    Modifiers::SHIFT_RIGHT,
    Modifiers::CTRL_LEFT,
    Modifiers::CTRL_RIGHT,
    Modifiers::OPT_LEFT,
    Modifiers::OPT_RIGHT,
];

/// Tous les bits de modificateur que la réconciliation peut toucher. FN en est exclu : Windows
/// ne signale jamais la touche Fn des portables (le firmware la gère), donc
/// la réconciliation ne doit pas l'effacer.
pub const RECONCILABLE: Modifiers = Modifiers::CMD
    .union(Modifiers::SHIFT)
    .union(Modifiers::CTRL)
    .union(Modifiers::OPT);

/// Modificateurs que l'on suit comme maintenus mais qui ne le sont plus physiquement.
pub fn stale_modifiers(tracked: Modifiers, physical: Modifiers) -> Modifiers {
    (tracked & RECONCILABLE) & !physical
}

/// Construit les événements synthétiques de relâchement qui retirent `stale` de `tracked`, dans
/// l'ordre MODIFIER_RELEASE_ORDER. Chaque événement porte l'ensemble des modificateurs à mesure qu'il
/// diminue, exactement comme si les touches avaient été relâchées une à une.
pub fn release_events(tracked: Modifiers, stale: Modifiers) -> Vec<KeyEvent> {
    let mut modifiers = tracked;
    let mut events = Vec::new();
    for modifier in MODIFIER_RELEASE_ORDER {
        if stale.contains(modifier) {
            modifiers &= !modifier;
            events.push(KeyEvent {
                modifiers,
                key: None,
                is_key_down: false,
                changed_modifier: Some(modifier),
            });
        }
    }
    events
}

/// Décide si un événement de touche de modificateur est caché aux autres applications,
/// et met à jour l'ensemble des modificateurs avalés.
///
/// La décision se prend une seule fois, à l'appui : un appui qui complète un raccourci
/// bloqué de modificateurs seuls est avalé. Elle vaut ensuite pendant toute la durée
/// de cet appui : ses répétitions automatiques et son relâchement sont avalés aussi, et
/// rien d'autre. Les autres applications voient donc soit la séquence complète
/// appui/répétition/relâchement d'une touche, soit rien : jamais un relâchement sans
/// appui (sans danger) ni, pire, un appui sans relâchement (un modificateur coincé
/// enfoncé dans tout le système).
///
/// `completes_hotkey` doit valoir false pour les répétitions automatiques : une répétition hérite de la
/// décision prise pour son appui.
pub fn swallow_modifier_event(
    swallowed: &mut Modifiers,
    modifier: Modifiers,
    is_key_down: bool,
    completes_hotkey: bool,
) -> bool {
    if !is_key_down {
        let was_swallowed = swallowed.contains(modifier);
        swallowed.remove(modifier);
        return was_swallowed;
    }
    if completes_hotkey {
        swallowed.insert(modifier);
    }
    swallowed.contains(modifier)
}

/// Voice patch : modificateurs dont le hook a bloqué le relâchement et que le système
/// croit encore enfoncés, alors que l'utilisateur ne les a pas appuyés de nouveau.
///
/// Un hook bas niveau qui répond en retard voit sa décision ignorée : Windows laisse passer
/// l'appui que le hook voulait avaler. Si le hook avale ensuite le relâchement, ou si le
/// relâchement qu'il renvoie après un masque se perd, la touche reste enfoncée pour tout
/// le système et chaque frappe devient un raccourci (Win+lettre). `blocked` : relâchements
/// bloqués par le hook ; `tracked` : touches que le hook voit maintenues maintenant ;
/// `logical` : touches que le système croit enfoncées (GetAsyncKeyState).
pub fn stuck_after_blocked_release(
    blocked: Modifiers,
    tracked: Modifiers,
    logical: Modifiers,
) -> Modifiers {
    blocked & !tracked & logical
}

#[cfg(test)]
mod stuck_tests {
    use super::*;

    const WIN: Modifiers = Modifiers::CMD_LEFT;
    const CTRL: Modifiers = Modifiers::CTRL_LEFT;

    #[test]
    fn a_blocked_release_the_system_still_holds_is_stuck() {
        // Appui sur Win passé malgré le hook (réponse en retard), relâchement avalé.
        assert_eq!(stuck_after_blocked_release(WIN, CTRL, WIN | CTRL), WIN);
    }

    #[test]
    fn a_blocked_release_the_system_never_saw_pressed_is_fine() {
        // Cas normal : l'appui avait été avalé aussi, le système n'a rien vu.
        assert_eq!(
            stuck_after_blocked_release(WIN, Modifiers::empty(), Modifiers::empty()),
            Modifiers::empty()
        );
    }

    #[test]
    fn a_key_pressed_again_is_left_to_the_user() {
        assert_eq!(
            stuck_after_blocked_release(WIN, WIN, WIN),
            Modifiers::empty()
        );
    }

    #[test]
    fn only_blocked_releases_are_repaired() {
        // Ctrl enfoncé pour le système sans relâchement bloqué : rien à corriger ici.
        assert_eq!(
            stuck_after_blocked_release(WIN, Modifiers::empty(), WIN | CTRL),
            WIN
        );
    }
}

#[cfg(test)]
mod swallow_tests {
    use super::*;

    const ALT: Modifiers = Modifiers::OPT_RIGHT;
    const SHIFT: Modifiers = Modifiers::SHIFT_LEFT;

    #[test]
    fn swallowed_press_takes_its_repeats_and_release_with_it() {
        // ticket amont #2319 : Alt droit seul est le raccourci. Laisser passer les
        // répétitions et le relâchement donne à l'application un appui bref isolé sur Alt.
        let mut swallowed = Modifiers::empty();
        assert!(swallow_modifier_event(&mut swallowed, ALT, true, true));
        assert!(swallow_modifier_event(&mut swallowed, ALT, true, false));
        assert!(swallow_modifier_event(&mut swallowed, ALT, true, false));
        assert!(swallow_modifier_event(&mut swallowed, ALT, false, false));
        assert_eq!(swallowed, Modifiers::empty());
    }

    #[test]
    fn passed_press_is_never_swallowed_later() {
        let mut swallowed = Modifiers::empty();
        assert!(!swallow_modifier_event(&mut swallowed, SHIFT, true, false));
        assert!(!swallow_modifier_event(&mut swallowed, SHIFT, true, false));
        assert!(!swallow_modifier_event(&mut swallowed, SHIFT, false, false));
        assert_eq!(swallowed, Modifiers::empty());
    }

    #[test]
    fn release_follows_its_own_press_not_the_other_keys() {
        // Shift passé, Alt avalé : chaque relâchement suit son propre appui,
        // quelle que soit la combinaison que forment les touches restantes.
        let mut swallowed = Modifiers::empty();
        assert!(!swallow_modifier_event(&mut swallowed, SHIFT, true, false));
        assert!(swallow_modifier_event(&mut swallowed, ALT, true, true));
        assert!(!swallow_modifier_event(&mut swallowed, SHIFT, false, false));
        assert_eq!(swallowed, ALT);
        assert!(swallow_modifier_event(&mut swallowed, ALT, false, false));
    }

    #[test]
    fn next_press_after_a_swallowed_one_is_decided_afresh() {
        let mut swallowed = Modifiers::empty();
        assert!(swallow_modifier_event(&mut swallowed, ALT, true, true));
        assert!(swallow_modifier_event(&mut swallowed, ALT, false, false));
        assert!(!swallow_modifier_event(&mut swallowed, ALT, true, false));
        assert!(!swallow_modifier_event(&mut swallowed, ALT, false, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_modifiers_flags_released_keys() {
        // Cmd+Ctrl suivis, mais seul Ctrl est encore physiquement maintenu : Cmd est périmé.
        let stale = stale_modifiers(
            Modifiers::CMD_LEFT | Modifiers::CTRL_LEFT,
            Modifiers::CTRL_LEFT,
        );
        assert_eq!(stale, Modifiers::CMD_LEFT);
    }

    #[test]
    fn stale_modifiers_empty_when_state_matches() {
        let tracked = Modifiers::SHIFT_LEFT | Modifiers::OPT_RIGHT;
        assert_eq!(stale_modifiers(tracked, tracked), Modifiers::empty());
        assert_eq!(
            stale_modifiers(Modifiers::empty(), Modifiers::CTRL_LEFT),
            Modifiers::empty()
        );
    }

    #[test]
    fn stale_modifiers_never_touches_fn() {
        // FN n'est pas réconciliable : jamais signalé comme périmé.
        let stale = stale_modifiers(Modifiers::FN | Modifiers::CMD_LEFT, Modifiers::empty());
        assert_eq!(stale, Modifiers::CMD_LEFT);
    }

    #[test]
    fn release_events_shrink_modifiers_one_key_at_a_time() {
        let tracked = Modifiers::CMD_LEFT | Modifiers::CTRL_LEFT | Modifiers::FN;
        let stale = Modifiers::CMD_LEFT | Modifiers::CTRL_LEFT;
        let events = release_events(tracked, stale);

        assert_eq!(events.len(), 2);
        // MODIFIER_RELEASE_ORDER : CMD_LEFT avant CTRL_LEFT.
        assert_eq!(events[0].changed_modifier, Some(Modifiers::CMD_LEFT));
        assert_eq!(events[0].modifiers, Modifiers::CTRL_LEFT | Modifiers::FN);
        assert!(!events[0].is_key_down);
        assert_eq!(events[0].key, None);
        assert_eq!(events[1].changed_modifier, Some(Modifiers::CTRL_LEFT));
        assert_eq!(events[1].modifiers, Modifiers::FN);
        assert!(!events[1].is_key_down);
    }

    #[test]
    fn release_events_empty_when_nothing_stale() {
        assert!(release_events(Modifiers::CMD_LEFT, Modifiers::empty()).is_empty());
    }
}
