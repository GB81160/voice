//! Fusionne le raccourci de dictée (Ctrl+Win) et celui du mode commande
//! (Ctrl+Win+Shift) en un seul appui physique.
//!
//! voice-keys compare les modificateurs exactement et déclenche Ctrl+Win dès que les
//! deux touches sont enfoncées : appuyer sur Ctrl, Win, puis Shift signale donc
//! d'abord le raccourci de dictée, puis celui du mode commande quelques millisecondes
//! plus tard. Les traiter comme deux raccourcis lancerait une dictée puis l'ignorerait (ou l'arrêterait).
//! [`ChordTracker`] transforme les fronts des deux liaisons en un seul appui, avec
//! un front « Shift a été ajouté » dont le coordinateur se sert pour basculer
//! l'enregistrement lancé par cet appui vers le mode commande.

/// Id de liaison du raccourci de dictée.
pub const DICTATION_BINDING: &str = "transcribe";
/// Id de liaison du raccourci du mode commande.
pub const COMMAND_BINDING: &str = "command_mode";

/// Lequel des deux raccourcis une liaison représente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordKey {
    Dictation,
    Command,
}

/// La touche de raccourci que représente un id de liaison, s'il y en a une.
#[must_use]
pub fn chord_key(binding_id: &str) -> Option<ChordKey> {
    match binding_id {
        DICTATION_BINDING => Some(ChordKey::Dictation),
        COMMAND_BINDING => Some(ChordKey::Command),
        _ => None,
    }
}

/// Ce que signifie un front de l'une ou l'autre liaison pour l'appui fusionné.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordEdge {
    /// L'appui a commencé ; `command` quand il a commencé avec Shift déjà enfoncé.
    Pressed { command: bool },
    /// Shift a rejoint un appui qui a commencé comme une dictée.
    CommandAdded,
    /// La dernière des deux liaisons a été relâchée.
    Released,
    /// Rien ne change pour l'appui fusionné.
    Ignored,
}

/// Les liaisons enfoncées. Voir la documentation du module.
#[derive(Debug, Default)]
pub struct ChordTracker {
    dictation_down: bool,
    command_down: bool,
}

impl ChordTracker {
    /// Fournit un front de liaison.
    pub fn on_key(&mut self, key: ChordKey, pressed: bool) -> ChordEdge {
        let was_down = self.dictation_down || self.command_down;
        let (this, other) = match key {
            ChordKey::Dictation => (self.dictation_down, self.command_down),
            ChordKey::Command => (self.command_down, self.dictation_down),
        };
        if pressed {
            if this {
                // voice-keys ne répète jamais un appui sans son relâchement : le
                // relâchement a été perdu (session verrouillée, changement de focus). On repart de zéro.
                *self = Self::default();
                self.set(key, true);
                return ChordEdge::Pressed {
                    command: key == ChordKey::Command,
                };
            }
            self.set(key, true);
            if !was_down {
                return ChordEdge::Pressed {
                    command: key == ChordKey::Command,
                };
            }
            return if key == ChordKey::Command {
                ChordEdge::CommandAdded
            } else {
                ChordEdge::Ignored
            };
        }
        if !this {
            return ChordEdge::Ignored;
        }
        self.set(key, false);
        if other {
            ChordEdge::Ignored
        } else {
            ChordEdge::Released
        }
    }

    fn set(&mut self, key: ChordKey, down: bool) {
        match key {
            ChordKey::Dictation => self.dictation_down = down,
            ChordKey::Command => self.command_down = down,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ChordEdge::{CommandAdded, Ignored, Pressed, Released};
    use super::ChordKey::{Command, Dictation};
    use super::*;

    fn run(steps: &[(ChordKey, bool)]) -> Vec<ChordEdge> {
        let mut tracker = ChordTracker::default();
        steps
            .iter()
            .map(|(key, pressed)| tracker.on_key(*key, *pressed))
            .collect()
    }

    #[test]
    fn bindings_map_to_chord_keys() {
        assert_eq!(chord_key("transcribe"), Some(Dictation));
        assert_eq!(chord_key("command_mode"), Some(Command));
        assert_eq!(chord_key("cancel"), None);
    }

    #[test]
    fn a_plain_dictation_press() {
        assert_eq!(
            run(&[(Dictation, true), (Dictation, false)]),
            [Pressed { command: false }, Released]
        );
    }

    #[test]
    fn shift_pressed_last_upgrades_the_press() {
        // Ctrl, Win, Shift enfoncés ; Shift, puis Win relâchés (Ctrl+Win reste reconnu
        // dans voice-keys jusqu'au relâchement de Win).
        assert_eq!(
            run(&[
                (Dictation, true),
                (Command, true),
                (Command, false),
                (Dictation, false)
            ]),
            [Pressed { command: false }, CommandAdded, Ignored, Released]
        );
    }

    #[test]
    fn shift_pressed_before_win_is_a_command_press() {
        assert_eq!(
            run(&[(Command, true), (Command, false)]),
            [Pressed { command: true }, Released]
        );
    }

    #[test]
    fn the_press_ends_with_the_last_release_in_any_order() {
        assert_eq!(
            run(&[
                (Dictation, true),
                (Command, true),
                (Dictation, false),
                (Command, false)
            ]),
            [Pressed { command: false }, CommandAdded, Ignored, Released]
        );
    }

    #[test]
    fn a_release_without_press_is_ignored() {
        assert_eq!(
            run(&[(Dictation, false), (Command, false)]),
            [Ignored, Ignored]
        );
    }

    #[test]
    fn a_lost_release_does_not_wedge_the_next_press() {
        assert_eq!(
            run(&[(Dictation, true), (Dictation, true), (Dictation, false)]),
            [
                Pressed { command: false },
                Pressed { command: false },
                Released
            ]
        );
    }
}
