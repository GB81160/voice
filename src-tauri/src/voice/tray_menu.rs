//! Le menu de la zone de notification de Voice : Dicter, Notes,
//! Réglages, Masquer la barre une heure, Quitter. `crate::tray` construit le
//! menu natif à partir de ces entrées ; `lib.rs` gère les ids.
#![warn(clippy::pedantic)]

/// Démarre une dictée, comme un clic sur la barre.
pub const DICTATE: &str = "dictate";
/// Annule la dictée en cours (id hérité, géré par `tray.rs`).
pub const CANCEL: &str = "cancel";
/// Ouvre la fenêtre principale sur l'écran Notes.
pub const NOTES: &str = "notes";
/// Ouvre les réglages (id hérité, géré par `tray.rs`).
pub const SETTINGS: &str = "settings";
/// « Masquer la barre une heure ».
pub const HIDE_BAR: &str = "hide_bar";
/// Réaffiche la barre avant la fin de l'heure.
pub const SHOW_BAR: &str = "show_bar";
/// Quitte Voice (id hérité, géré par `tray.rs`).
pub const QUIT: &str = "quit";

/// Événement qui indique à la fenêtre principale quel écran ouvrir (`"notes"` ou
/// `"settings"`).
pub const NAVIGATE_EVENT: &str = "voice-navigate";

/// Une ligne du menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Item {
        id: &'static str,
        label: &'static str,
    },
    Separator,
}

/// Ce dont le menu dépend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuState {
    /// Une dictée est en cours d'enregistrement, de transcription ou de mise en forme.
    pub busy: bool,
    /// L'utilisateur a masqué la barre pour une heure.
    pub bar_hidden: bool,
}

/// Le menu pour `state`, de haut en bas.
#[must_use]
pub fn entries(state: MenuState) -> Vec<Entry> {
    let dictation = if state.busy {
        Entry::Item {
            id: CANCEL,
            label: "Annuler la dictée",
        }
    } else {
        Entry::Item {
            id: DICTATE,
            label: "Dicter",
        }
    };
    let bar = if state.bar_hidden {
        Entry::Item {
            id: SHOW_BAR,
            label: "Réafficher la barre",
        }
    } else {
        Entry::Item {
            id: HIDE_BAR,
            label: "Masquer la barre une heure",
        }
    };
    vec![
        dictation,
        Entry::Item {
            id: NOTES,
            label: "Notes",
        },
        Entry::Item {
            id: SETTINGS,
            label: "Réglages",
        },
        bar,
        Entry::Separator,
        Entry::Item {
            id: QUIT,
            label: "Quitter",
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(state: MenuState) -> Vec<&'static str> {
        entries(state)
            .into_iter()
            .map(|entry| match entry {
                Entry::Item { label, .. } => label,
                Entry::Separator => "—",
            })
            .collect()
    }

    #[test]
    fn the_idle_menu_follows_the_ergonomics_spec() {
        assert_eq!(
            labels(MenuState::default()),
            [
                "Dicter",
                "Notes",
                "Réglages",
                "Masquer la barre une heure",
                "—",
                "Quitter"
            ]
        );
    }

    #[test]
    fn a_running_dictation_can_be_cancelled() {
        let state = MenuState {
            busy: true,
            bar_hidden: false,
        };
        assert_eq!(
            entries(state)[0],
            Entry::Item {
                id: CANCEL,
                label: "Annuler la dictée"
            }
        );
    }

    #[test]
    fn a_hidden_bar_can_be_shown_again() {
        let state = MenuState {
            busy: false,
            bar_hidden: true,
        };
        assert!(entries(state).contains(&Entry::Item {
            id: SHOW_BAR,
            label: "Réafficher la barre"
        }));
    }

    #[test]
    fn ids_are_unique() {
        for state in [
            MenuState::default(),
            MenuState {
                busy: true,
                bar_hidden: true,
            },
        ] {
            let mut ids: Vec<_> = entries(state)
                .into_iter()
                .filter_map(|entry| match entry {
                    Entry::Item { id, .. } => Some(id),
                    Entry::Separator => None,
                })
                .collect();
            let count = ids.len();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), count);
        }
    }
}
