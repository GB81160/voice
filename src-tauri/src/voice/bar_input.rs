//! Ce que font les actions de la souris sur la barre flottante : les boutons
//! démarrer, arrêter et annuler, le menu du clic droit, et les zones de la
//! fenêtre de la barre (en grande partie transparente) qui captent la souris.
//!
//! Seules les décisions vivent ici ; `crate::overlay` et
//! `crate::commands::voice_bar` les appliquent.
#![warn(clippy::pedantic)]

use crate::voice::bar::BarPhase;
use serde::Deserialize;
use specta::Type;

/// Une dictée demandée depuis l'interface (barre ou « Essayer la dictée »).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationRequest {
    /// Clic sur la barre au repos : commencer l'écoute.
    Start,
    /// Le bouton de validation : arrêter l'écoute et coller, comme un second Ctrl+Win.
    Stop,
}

/// Indique si `request` bascule la dictée maintenant.
///
/// Le coordinateur prend une seule bascule pour le démarrage et l'arrêt, et
/// retient un appui fait pendant le traitement d'une dictée pour lancer la
/// suivante. Un démarrage ne passe donc que si rien ne tourne, et un arrêt
/// que pendant l'enregistrement : un clic tardif ne lance jamais de dictée non voulue.
#[must_use]
pub fn should_toggle(request: DictationRequest, phase: BarPhase, recording: bool) -> bool {
    match request {
        DictationRequest::Start => !recording && matches!(phase, BarPhase::Idle | BarPhase::Error),
        DictationRequest::Stop => recording,
    }
}

/// Menu du clic droit de la barre : id de « Masquer une heure ».
pub const MENU_HIDE_FOR_AN_HOUR: &str = "bar_hide_for_an_hour";
/// Menu du clic droit de la barre : id de « Ouvrir Voice ».
pub const MENU_OPEN_VOICE: &str = "bar_open_voice";

/// Les entrées du menu du clic droit, `(id, label)`, dans l'ordre.
pub const CONTEXT_MENU: [(&str, &str); 2] = [
    (MENU_HIDE_FOR_AN_HOUR, "Masquer une heure"),
    (MENU_OPEN_VOICE, "Ouvrir Voice"),
];

/// Un rectangle de la page de la barre qui capte la souris (la pilule, une
/// notification visible), en pixels CSS depuis le coin haut gauche de la page.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Type)]
pub struct HitArea {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Indique si le curseur survole une des zones `areas`.
///
/// `cursor` et `window_origin` sont en pixels physiques de l'écran ; `zoom` est
/// le nombre de pixels physiques par pixel CSS (échelle d'affichage multipliée
/// par l'échelle du texte de Windows). `None` signifie que la page n'a pas dit
/// où est sa pilule : toute la fenêtre capte alors la souris, comme avant le clic traversant.
#[must_use]
pub fn catches_mouse(
    areas: Option<&[HitArea]>,
    window_origin: (i32, i32),
    zoom: f64,
    cursor: (i32, i32),
) -> bool {
    let Some(areas) = areas else {
        return true;
    };
    if zoom <= 0.0 {
        return true;
    }
    let x = f64::from(cursor.0 - window_origin.0) / zoom;
    let y = f64::from(cursor.1 - window_origin.1) / zoom;
    areas.iter().any(|area| {
        x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_only_goes_through_when_nothing_runs() {
        assert!(should_toggle(
            DictationRequest::Start,
            BarPhase::Idle,
            false
        ));
        assert!(should_toggle(
            DictationRequest::Start,
            BarPhase::Error,
            false
        ));
        for phase in [
            BarPhase::Recording,
            BarPhase::Transcribing,
            BarPhase::Formatting,
        ] {
            assert!(!should_toggle(DictationRequest::Start, phase, false));
        }
        assert!(!should_toggle(
            DictationRequest::Start,
            BarPhase::Idle,
            true
        ));
    }

    #[test]
    fn a_stop_only_goes_through_while_recording() {
        assert!(should_toggle(
            DictationRequest::Stop,
            BarPhase::Recording,
            true
        ));
        for phase in [BarPhase::Transcribing, BarPhase::Formatting, BarPhase::Idle] {
            assert!(!should_toggle(DictationRequest::Stop, phase, false));
        }
    }

    #[test]
    fn the_context_menu_is_french_and_unique() {
        assert_eq!(CONTEXT_MENU[0].1, "Masquer une heure");
        assert_eq!(CONTEXT_MENU[1].1, "Ouvrir Voice");
        assert_ne!(CONTEXT_MENU[0].0, CONTEXT_MENU[1].0);
    }

    const PILL: HitArea = HitArea {
        x: 64.0,
        y: 80.0,
        width: 172.0,
        height: 40.0,
    };

    #[test]
    fn without_areas_the_whole_window_catches_the_mouse() {
        assert!(catches_mouse(None, (0, 0), 1.0, (5000, 5000)));
    }

    #[test]
    fn only_the_areas_catch_the_mouse() {
        let areas = [PILL];
        // Fenêtre en (1000, 900), échelle 100 %.
        assert!(catches_mouse(Some(&areas), (1000, 900), 1.0, (1064, 980)));
        assert!(catches_mouse(Some(&areas), (1000, 900), 1.0, (1235, 1019)));
        // La zone transparente au-dessus de la pilule laisse passer les clics.
        assert!(!catches_mouse(Some(&areas), (1000, 900), 1.0, (1100, 950)));
        // Les bords droit et bas sont exclus.
        assert!(!catches_mouse(Some(&areas), (1000, 900), 1.0, (1236, 990)));
        assert!(!catches_mouse(Some(&areas), (1000, 900), 1.0, (1100, 1020)));
        assert!(!catches_mouse(Some(&[]), (1000, 900), 1.0, (1100, 990)));
    }

    #[test]
    fn areas_follow_the_zoom_and_negative_origins() {
        let areas = [PILL];
        // 150 % sur un écran à gauche de l'écran principal.
        assert!(catches_mouse(
            Some(&areas),
            (-1920, 0),
            1.5,
            (-1920 + 100, 125)
        ));
        assert!(!catches_mouse(
            Some(&areas),
            (-1920, 0),
            1.5,
            (-1920 + 100, 100)
        ));
    }
}
