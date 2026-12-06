//! Instrumentation de la latence d'une dictée.
//!
//! Enregistre des horodatages monotones à chaque étape d'une dictée et journalise
//! les durées entre elles avec `tracing`, au niveau debug, sous la cible stable
//! [`TARGET`]. Le texte dicté n'est jamais vu ni journalisé ici.
//!
//! Chaque événement de mesure porte trois champs structurés que des scripts peuvent
//! extraire du fichier journal (voir `scripts/latences.ps1`) :
//!
//! - `dictee` : numéro de la dictée, croissant à partir de 1 depuis le lancement de l'app ;
//! - `phase` : une des valeurs de [`Phase::as_str`] (`appui_ecoute`, `arret_texte`,
//!   `texte_colle`, `arret_colle`) ;
//! - `ms` : durée en millisecondes, arrondie à une décimale.
//!
//! Les fonctions globales ([`shortcut_pressed`], [`recording_active`],
//! [`stop_requested`], [`text_ready`], [`pasted`], [`cancelled`]) forment une fine
//! couche, sûre entre threads, au-dessus de [`DictationTimer`], qui contient la
//! logique pure et reçoit l'[`Instant`] courant en paramètre pour être testable.
//! Des appels dans le désordre ne paniquent jamais et ne produisent jamais de mesure.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Cible `tracing` de tous les événements de chronométrage.
pub const TARGET: &str = "voice::timing";

/// Un intervalle mesuré entre deux étapes d'une dictée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Appui sur le raccourci qui lance l'écoute → premier tampon du micro.
    PressToListen,
    /// Demande d'arrêt → texte final prêt.
    StopToText,
    /// Texte final prêt → collage terminé.
    TextToPaste,
    /// Demande d'arrêt → collage terminé.
    StopToPaste,
}

impl Phase {
    /// Identifiant stable écrit dans le champ `phase` du journal.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PressToListen => "appui_ecoute",
            Self::StopToText => "arret_texte",
            Self::TextToPaste => "texte_colle",
            Self::StopToPaste => "arret_colle",
        }
    }

    /// Libellé lisible en français utilisé dans le message du journal.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PressToListen => "Appui → écoute",
            Self::StopToText => "Arrêt → texte prêt",
            Self::TextToPaste => "Texte prêt → collé",
            Self::StopToPaste => "Arrêt → collé",
        }
    }
}

/// Une durée produite par [`DictationTimer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measurement {
    /// Numéro de la dictée, à partir de 1.
    pub dictation: u64,
    /// L'intervalle mesuré.
    pub phase: Phase,
    /// Durée mesurée.
    pub duration: Duration,
}

impl Measurement {
    /// Durée en millisecondes, arrondie à une décimale.
    #[must_use]
    pub fn millis(&self) -> f64 {
        (self.duration.as_secs_f64() * 10_000.0).round() / 10.0
    }
}

#[derive(Debug, Clone, Copy)]
struct Dictation {
    id: u64,
    pressed: Instant,
    recording: Option<Instant>,
    stopped: Option<Instant>,
    text_ready: Option<Instant>,
}

/// Machine à états pure des horodatages d'une dictée.
#[derive(Debug, Default)]
pub struct DictationTimer {
    last_id: u64,
    current: Option<Dictation>,
}

impl DictationTimer {
    /// Crée un chronomètre inactif.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_id: 0,
            current: None,
        }
    }

    /// Raccourci appuyé pour lancer l'écoute. Démarre une nouvelle dictée et abandonne
    /// celle qui n'était pas terminée.
    pub fn shortcut_pressed(&mut self, now: Instant) {
        self.last_id = self.last_id.wrapping_add(1);
        self.current = Some(Dictation {
            id: self.last_id,
            pressed: now,
            recording: None,
            stopped: None,
            text_ready: None,
        });
    }

    /// Premier tampon du micro reçu. Mesure appui → écoute une fois par dictée, et
    /// seulement avant la demande d'arrêt.
    pub fn recording_active(&mut self, now: Instant) -> Option<Measurement> {
        let dictation = self.current.as_mut()?;
        if dictation.recording.is_some() || dictation.stopped.is_some() {
            return None;
        }
        let duration = now.checked_duration_since(dictation.pressed)?;
        dictation.recording = Some(now);
        Some(Measurement {
            dictation: dictation.id,
            phase: Phase::PressToListen,
            duration,
        })
    }

    /// Second appui sur le raccourci (arrêt). Ignoré sans dictée démarrée, si elle est
    /// déjà arrêtée, ou si `now` précède l'appui.
    pub fn stop_requested(&mut self, now: Instant) {
        if let Some(dictation) = self.current.as_mut() {
            if dictation.stopped.is_none() && now >= dictation.pressed {
                dictation.stopped = Some(now);
            }
        }
    }

    /// Texte final prêt. Mesure arrêt → texte prêt, une fois, après un arrêt.
    pub fn text_ready(&mut self, now: Instant) -> Option<Measurement> {
        let dictation = self.current.as_mut()?;
        if dictation.text_ready.is_some() {
            return None;
        }
        let duration = now.checked_duration_since(dictation.stopped?)?;
        dictation.text_ready = Some(now);
        Some(Measurement {
            dictation: dictation.id,
            phase: Phase::StopToText,
            duration,
        })
    }

    /// Collage terminé. Mesure texte prêt → collé et arrêt → collé, puis clôt la
    /// dictée. Ne renvoie rien si l'arrêt et le texte prêt n'ont pas tous deux été
    /// enregistrés avant `now`.
    pub fn pasted(&mut self, now: Instant) -> Option<[Measurement; 2]> {
        let dictation = self.current?;
        let stopped = dictation.stopped?;
        let text_ready = dictation.text_ready?;
        let text_to_paste = now.checked_duration_since(text_ready)?;
        let stop_to_paste = now.checked_duration_since(stopped)?;
        self.current = None;
        Some([
            Measurement {
                dictation: dictation.id,
                phase: Phase::TextToPaste,
                duration: text_to_paste,
            },
            Measurement {
                dictation: dictation.id,
                phase: Phase::StopToPaste,
                duration: stop_to_paste,
            },
        ])
    }

    /// Dictée annulée : oublie la dictée en cours.
    pub fn cancelled(&mut self) {
        self.current = None;
    }
}

static TIMER: Mutex<DictationTimer> = Mutex::new(DictationTimer::new());

fn with_timer<R>(f: impl FnOnce(&mut DictationTimer) -> R) -> R {
    // Un verrou empoisonné signifie seulement qu'un autre thread a paniqué en pleine
    // mise à jour ; les horodatages restent utilisables, donc on continue plutôt que de
    // propager la panique.
    let mut timer = TIMER.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut timer)
}

fn emit(measurement: Measurement) {
    let ms = measurement.millis();
    tracing::debug!(
        target: TARGET,
        dictee = measurement.dictation,
        phase = measurement.phase.as_str(),
        ms,
        "{} : {:.1} ms",
        measurement.phase.label(),
        ms
    );
}

/// Appui sur le raccourci qui lance l'écoute.
pub fn shortcut_pressed() {
    let now = Instant::now();
    with_timer(|timer| timer.shortcut_pressed(now));
}

/// Premier tampon du micro reçu ; journalise appui → écoute une fois par dictée.
pub fn recording_active() {
    let now = Instant::now();
    if let Some(measurement) = with_timer(|timer| timer.recording_active(now)) {
        emit(measurement);
    }
}

/// Second appui sur le raccourci (arrêt).
pub fn stop_requested() {
    let now = Instant::now();
    with_timer(|timer| timer.stop_requested(now));
}

/// Texte final prêt ; journalise arrêt → texte prêt.
pub fn text_ready() {
    let now = Instant::now();
    if let Some(measurement) = with_timer(|timer| timer.text_ready(now)) {
        emit(measurement);
    }
}

/// Collage terminé ; journalise texte prêt → collé et arrêt → collé.
pub fn pasted() {
    let now = Instant::now();
    if let Some(measurements) = with_timer(|timer| timer.pasted(now)) {
        for measurement in measurements {
            emit(measurement);
        }
    }
}

/// Dictée annulée ; réinitialise l'état.
pub fn cancelled() {
    with_timer(DictationTimer::cancelled);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn full_dictation_produces_four_measurements() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);

        let listen = timer.recording_active(t0 + ms(42)).unwrap();
        assert_eq!(listen.dictation, 1);
        assert_eq!(listen.phase, Phase::PressToListen);
        assert_eq!(listen.duration, ms(42));

        timer.stop_requested(t0 + ms(15_000));
        let text = timer.text_ready(t0 + ms(15_400)).unwrap();
        assert_eq!(text.phase, Phase::StopToText);
        assert_eq!(text.duration, ms(400));

        let [to_paste, total] = timer.pasted(t0 + ms(15_450)).unwrap();
        assert_eq!(to_paste.phase, Phase::TextToPaste);
        assert_eq!(to_paste.duration, ms(50));
        assert_eq!(total.phase, Phase::StopToPaste);
        assert_eq!(total.duration, ms(450));
        assert_eq!(total.dictation, 1);
    }

    #[test]
    fn recording_active_is_measured_once() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);
        assert!(timer.recording_active(t0 + ms(10)).is_some());
        assert!(timer.recording_active(t0 + ms(20)).is_none());
    }

    #[test]
    fn recording_active_after_stop_is_ignored() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);
        timer.stop_requested(t0 + ms(100));
        assert!(timer.recording_active(t0 + ms(120)).is_none());
    }

    #[test]
    fn calls_without_press_do_nothing() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        assert!(timer.recording_active(t0).is_none());
        timer.stop_requested(t0);
        assert!(timer.text_ready(t0).is_none());
        assert!(timer.pasted(t0).is_none());
        timer.cancelled();
    }

    #[test]
    fn text_ready_without_stop_is_ignored() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);
        assert!(timer.text_ready(t0 + ms(10)).is_none());
        // Un arrêt ultérieur permet quand même une mesure normale.
        timer.stop_requested(t0 + ms(20));
        assert_eq!(timer.text_ready(t0 + ms(30)).unwrap().duration, ms(10));
    }

    #[test]
    fn pasted_without_stop_or_text_is_ignored() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);
        assert!(timer.pasted(t0 + ms(10)).is_none());
        timer.stop_requested(t0 + ms(20));
        assert!(timer.pasted(t0 + ms(30)).is_none());
        assert!(timer.text_ready(t0 + ms(40)).is_some());
        assert!(timer.pasted(t0 + ms(50)).is_some());
    }

    #[test]
    fn pasted_twice_measures_once() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);
        timer.stop_requested(t0 + ms(10));
        timer.text_ready(t0 + ms(20));
        assert!(timer.pasted(t0 + ms(30)).is_some());
        assert!(timer.pasted(t0 + ms(40)).is_none());
        assert!(timer.text_ready(t0 + ms(50)).is_none());
    }

    #[test]
    fn second_stop_keeps_first_instant() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);
        timer.stop_requested(t0 + ms(100));
        timer.stop_requested(t0 + ms(300));
        assert_eq!(timer.text_ready(t0 + ms(400)).unwrap().duration, ms(300));
    }

    #[test]
    fn instants_in_the_past_are_ignored() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0 + ms(100));
        assert!(timer.recording_active(t0).is_none());
        timer.stop_requested(t0);
        assert!(timer.text_ready(t0 + ms(200)).is_none());
        timer.stop_requested(t0 + ms(300));
        assert!(timer.text_ready(t0 + ms(250)).is_none());
        assert!(timer.text_ready(t0 + ms(350)).is_some());
        assert!(timer.pasted(t0 + ms(340)).is_none());
    }

    #[test]
    fn cancel_resets_and_next_press_gets_new_id() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);
        timer.stop_requested(t0 + ms(10));
        timer.cancelled();
        assert!(timer.text_ready(t0 + ms(20)).is_none());
        assert!(timer.pasted(t0 + ms(30)).is_none());

        timer.shortcut_pressed(t0 + ms(40));
        assert_eq!(timer.recording_active(t0 + ms(45)).unwrap().dictation, 2);
    }

    #[test]
    fn new_press_replaces_unfinished_dictation() {
        let t0 = Instant::now();
        let mut timer = DictationTimer::new();
        timer.shortcut_pressed(t0);
        timer.stop_requested(t0 + ms(10));
        timer.shortcut_pressed(t0 + ms(20));
        assert!(timer.text_ready(t0 + ms(30)).is_none());
    }

    #[test]
    fn millis_rounds_to_one_decimal() {
        let measurement = Measurement {
            dictation: 1,
            phase: Phase::StopToPaste,
            duration: Duration::from_micros(123_456),
        };
        assert!((measurement.millis() - 123.5).abs() < f64::EPSILON);
    }

    #[test]
    fn phase_identifiers_are_stable() {
        assert_eq!(Phase::PressToListen.as_str(), "appui_ecoute");
        assert_eq!(Phase::StopToText.as_str(), "arret_texte");
        assert_eq!(Phase::TextToPaste.as_str(), "texte_colle");
        assert_eq!(Phase::StopToPaste.as_str(), "arret_colle");
    }

    #[test]
    fn global_functions_never_panic_out_of_order() {
        pasted();
        text_ready();
        stop_requested();
        recording_active();
        cancelled();
        shortcut_pressed();
        recording_active();
        recording_active();
        stop_requested();
        text_ready();
        pasted();
        pasted();
        cancelled();
    }
}
