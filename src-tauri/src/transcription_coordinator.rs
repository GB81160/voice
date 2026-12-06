use crate::actions::ACTION_MAP;
use crate::managers::audio::AudioRecordingManager;
use crate::settings::ShortcutActivation;
use crate::voice::hotkey::{chord_key, ChordEdge, ChordTracker, DICTATION_BINDING};
use log::{debug, error, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_specta::Event;

const DEBOUNCE: Duration = Duration::from_millis(30);
const RELEASE_GRACE: Duration = Duration::from_millis(50);

/// Événements de phase d'enregistrement pour les fenêtres qui suivent le déroulé (l'essai du premier lancement).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum RecordingPhase {
    /// L'enregistrement a commencé.
    Started,
    /// La touche est remontée avant le seuil de maintien (ou le raccourci est en
    /// bascule) : l'enregistrement reste actif jusqu'à l'appui suivant.
    Locked,
    /// L'enregistrement est terminé ; la transcription suit.
    Stopped,
    /// La session a été annulée.
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
pub struct RecordingStateEvent {
    pub phase: RecordingPhase,
}

fn emit_recording_phase(app: &AppHandle, phase: RecordingPhase) {
    if let Err(e) = (RecordingStateEvent { phase }).emit(app) {
        warn!("Failed to emit recording state {phase:?}: {e}");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PttAction {
    Passthrough,
    DeferRelease,
    CancelRelease,
}

/// Un relâchement de touche différé de `RELEASE_GRACE` pour qu'un appui
/// d'auto-répétition X11 synthétisé puisse l'annuler (#1539). Quand le délai de
/// grâce expire, le maintien est résolu par [`CoordinatorState::finish_hold`]
/// (enregistrement) ou [`CoordinatorState::finish_pending_hold`] (appui mémorisé
/// pendant l'occupation).
struct PendingRelease {
    binding_id: String,
    hotkey_string: String,
    deadline: Instant,
    /// Moment où la touche est réellement remontée. La durée du maintien est mesurée
    /// jusqu'à cet instant, pas jusqu'à l'expiration du délai de grâce.
    released_at: Instant,
    /// Les maintiens au moins aussi longs arrêtent l'enregistrement ; les plus courts
    /// le verrouillent. L'appui-pour-parler passe zéro pour que chaque relâchement arrête.
    hold_threshold: Duration,
}

/// Un appui arrivé pendant que le pipeline traitait encore la transcription
/// précédente. Les déclencheurs de type bascule (SIGUSR2, options de la CLI,
/// certains pédaliers) changent d'état à chaque front, donc ignorer un appui pendant
/// l'occupation désynchronise la parité : le front suivant lance un enregistrement
/// que personne n'arrêtera jamais.
struct PendingPress {
    binding_id: String,
    hotkey_string: String,
    /// Le vrai moment de l'appui, pour qu'un maintien à cheval sur le vidage soit
    /// quand même mesuré depuis l'appui de l'utilisateur, pas depuis le début de
    /// l'enregistrement.
    pressed_at: Instant,
    /// L'enregistrement démarrera verrouillé quand le pipeline se videra : activé dès
    /// le départ pour la bascule, et pour le maintien ou bascule une fois la touche
    /// remontée dans le seuil (un appui bref). Un appui en attente non verrouillé est
    /// une touche qu'on pense encore enfoncée.
    locked: bool,
    /// Voice : l'appui est (ou est devenu) un appui du mode Commande.
    command: bool,
}

impl PendingPress {
    fn remembered(&self) -> Remembered {
        if self.locked {
            Remembered::Locked
        } else {
            Remembered::Held
        }
    }
}

/// Le type d'appui qui attend déjà le vidage du pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Remembered {
    /// La touche est encore enfoncée, à notre connaissance.
    Held,
    /// Un appui en bascule ou un appui bref reconnu : il lancera une session verrouillée.
    Locked,
}

/// Suivi de l'appui de touche qui a lancé l'enregistrement en cours.
struct Hold {
    pressed_at: Instant,
    /// L'enregistrement survit à la touche : l'appui suivant l'arrête, les relâchements
    /// sont ignorés. Toujours actif pour la bascule ; actif pour le maintien ou bascule
    /// une fois qu'un relâchement a été reconnu comme un appui bref.
    locked: bool,
}

/// Que faire d'une entrée qui arrive pendant que le pipeline est occupé
/// (`Stage::Processing`). `remembered` est l'appui du même raccourci qui attend
/// déjà le vidage du pipeline, s'il y en a un.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BusyAction {
    /// Ignore complètement l'entrée.
    Ignore,
    /// Mémorise l'appui ; lance l'enregistrement quand le pipeline a fini.
    Remember,
    /// Cet appui annule un appui mémorisé auparavant : deux appuis pendant une même
    /// période d'occupation s'annulent, exactement comme un appui arrête une session
    /// verrouillée une fois l'enregistrement lancé.
    Forget,
}

fn classify_busy_input(
    is_pressed: bool,
    mode: ShortcutActivation,
    remembered: Option<Remembered>,
) -> BusyAction {
    use ShortcutActivation::*;
    match (mode, is_pressed, remembered) {
        // Bascule : les appuis alternent mémoriser/oublier pour préserver la parité.
        (Toggle, true, Some(_)) => BusyAction::Forget,
        (Toggle, true, None) => BusyAction::Remember,
        // Le mode bascule ignore les relâchements.
        (Toggle, false, _) => BusyAction::Ignore,
        // Modes à maintien : un appui pendant l'occupation signifie que l'utilisateur
        // maintient la touche, donc on démarre dès que le pipeline se vide. Un appui sur un
        // appui bref en file l'arrête (parité) ; un appui alors que la touche est déjà
        // enfoncée est une répétition.
        (PushToTalk | HoldOrToggle, true, None) => BusyAction::Remember,
        (PushToTalk | HoldOrToggle, true, Some(Remembered::Locked)) => BusyAction::Forget,
        (PushToTalk | HoldOrToggle, true, Some(Remembered::Held)) => BusyAction::Ignore,
        // Les relâchements d'un appui maintenu en attente sont différés par la fenêtre de
        // grâce avant d'arriver ici, puis résolus par `finish_pending_hold` ; tout autre
        // relâchement (aucun appui mémorisé, ou déjà verrouillé) est du bruit.
        (PushToTalk | HoldOrToggle, false, _) => BusyAction::Ignore,
    }
}

/// Cycle de vie du pipeline.
#[derive(Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    Recording(String), // binding_id
    Processing,
}

/// Un front clavier ou signal pour un raccourci de transcription.
struct InputEvent {
    binding_id: String,
    hotkey_string: String,
    is_pressed: bool,
    mode: ShortcutActivation,
    /// Maintien ou bascule : durée d'appui minimale qui compte comme un maintien.
    hold_threshold: Duration,
    /// Déclencheurs externes (SIGUSR2, options de la CLI) plutôt que touches physiques.
    /// Ils se déclenchent à chaque front par conception et ne doivent jamais être
    /// filtrés par l'anti-rebond : en ignorer un désynchronise la parité de la bascule
    /// et bloque l'enregistrement en marche.
    external: bool,
    /// Moment où l'émetteur a observé le front, pas celui où le thread du coordinateur
    /// le retire de la file. Le coordinateur exécute `Effect::Start` directement, et la
    /// première activation après le démarrage passe des centaines de millisecondes à
    /// initialiser le micro ; un relâchement en file derrière ce blocage doit quand même
    /// être mesuré depuis le vrai relâchement, sinon un appui bref est classé comme
    /// maintien et l'enregistrement tout juste lancé s'arrête sans aucun échantillon
    /// (#2089). La boucle le passe comme `now` à `on_input`.
    received_at: Instant,
}

impl InputEvent {
    /// La durée de maintien à partir de laquelle un relâchement arrête l'enregistrement.
    fn effective_hold_threshold(&self) -> Duration {
        match self.mode {
            ShortcutActivation::HoldOrToggle => self.hold_threshold,
            // Chaque relâchement arrête ; la bascule ne diffère jamais les relâchements.
            ShortcutActivation::PushToTalk | ShortcutActivation::Toggle => Duration::ZERO,
        }
    }
}

/// Un effet de bord décidé par [`CoordinatorState`] ; le thread du coordinateur est
/// le seul à l'exécuter. Garder les décisions pures permet aux tests de piloter les
/// transitions exactes de la production sans `AppHandle` Tauri ni vraies minuteries.
#[derive(Debug, PartialEq, Eq)]
enum Effect {
    Start {
        binding_id: String,
        hotkey_string: String,
        /// Voice : l'enregistrement est une instruction du mode Commande.
        command: bool,
    },
    /// Voice : Shift a rejoint l'appui qui a lancé l'enregistrement en cours, qui
    /// devient une instruction du mode Commande.
    Upgrade,
    Stop {
        binding_id: String,
        hotkey_string: String,
    },
}

/// Commandes traitées dans l'ordre par le thread du coordinateur.
enum Command {
    Input(InputEvent),
    Cancel { recording_was_active: bool },
    ProcessingFinished,
}

/// Décide si un relâchement de touche doit être différé (pour que l'auto-répétition
/// puisse l'annuler) ou si un appui annule un relâchement différé. `hold_to_talk`
/// indique si un relâchement termine actuellement la session : vrai pour
/// l'appui-pour-parler et pour une session maintien ou bascule non verrouillée, faux
/// pour la bascule et une session verrouillée. `held_binding` est le raccourci dont
/// on pense que la touche est enfoncée : celui qui enregistre, ou celui mémorisé
/// pendant que le pipeline est occupé.
fn classify_ptt_event(
    pending_release_binding: Option<&str>,
    is_pressed: bool,
    hold_to_talk: bool,
    binding_id: &str,
    held_binding: Option<&str>,
) -> PttAction {
    if !hold_to_talk {
        return PttAction::Passthrough;
    }

    if is_pressed {
        if pending_release_binding == Some(binding_id) {
            PttAction::CancelRelease
        } else {
            PttAction::Passthrough
        }
    } else if held_binding == Some(binding_id) && pending_release_binding.is_none() {
        PttAction::DeferRelease
    } else {
        PttAction::Passthrough
    }
}

/// Machine à états pure du cycle de vie : prend toutes les décisions de transition
/// (grâce au relâchement, distinction maintien ou appui bref, anti-rebond,
/// mémoriser/oublier pendant l'occupation du pipeline, annulation, vidage). Produit
/// des [`Effect`]s au lieu de toucher à l'app, pour que les tests unitaires
/// exercent la vraie logique de production.
///
/// Les trois modes d'activation passent par une seule machine. Un enregistrement
/// démarre à l'appui dans tous les modes ; c'est la façon dont il se termine qui
/// diffère :
///
/// * appui-pour-parler : chaque relâchement arrête (seuil de maintien nul)
/// * bascule : les relâchements sont ignorés, l'appui suivant arrête (verrouillé dès le départ)
/// * maintien ou bascule : un relâchement après un long maintien arrête ; un
///   relâchement après un appui bref verrouille la session, et l'appui suivant arrête
struct CoordinatorState {
    stage: Stage,
    hold: Option<Hold>,
    last_press: Option<Instant>,
    pending_release: Option<PendingRelease>,
    pending_press: Option<PendingPress>,
    /// Voice : fusionne les raccourcis Ctrl+Win et Ctrl+Win+Shift en un seul appui.
    chord: ChordTracker,
    /// Voice : moment où l'appui physique actuel sur l'accord a commencé.
    chord_pressed_at: Option<Instant>,
    /// Voice : l'enregistrement en cours est une instruction du mode Commande.
    session_command: bool,
}

impl CoordinatorState {
    fn new() -> Self {
        Self {
            stage: Stage::Idle,
            hold: None,
            last_press: None,
            pending_release: None,
            pending_press: None,
            chord: ChordTracker::default(),
            chord_pressed_at: None,
            session_command: false,
        }
    }

    /// Voice : point d'entrée de toutes les entrées. Les raccourcis de dictée et du mode
    /// Commande sont d'abord fusionnés en un seul appui physique (voir
    /// `voice::hotkey`), qui passe ensuite par [`Self::on_input`] comme raccourci de
    /// dictée. Les autres raccourcis et les déclencheurs externes passent
    /// directement.
    fn on_chord_input(&mut self, input: InputEvent, now: Instant) -> Option<Effect> {
        let key = match chord_key(&input.binding_id) {
            Some(key) if !input.external => key,
            _ => return self.on_input(input, now),
        };
        match self.chord.on_key(key, input.is_pressed) {
            ChordEdge::Pressed { command } => {
                self.chord_pressed_at = Some(now);
                let input = InputEvent {
                    binding_id: DICTATION_BINDING.to_string(),
                    ..input
                };
                let effect = self.on_input(input, now);
                if let Some(pending) = self.pending_press.as_mut() {
                    if pending.pressed_at == now {
                        pending.command = command;
                    }
                }
                match effect {
                    Some(Effect::Start {
                        binding_id,
                        hotkey_string,
                        ..
                    }) => {
                        self.session_command = command;
                        Some(Effect::Start {
                            binding_id,
                            hotkey_string,
                            command,
                        })
                    }
                    other => other,
                }
            }
            ChordEdge::Released => self.on_input(
                InputEvent {
                    binding_id: DICTATION_BINDING.to_string(),
                    is_pressed: false,
                    ..input
                },
                now,
            ),
            ChordEdge::CommandAdded => self.on_command_added(),
            ChordEdge::Ignored => None,
        }
    }

    /// Voice : Shift a rejoint l'appui actuel sur l'accord. Un enregistrement lancé par
    /// cet appui devient une instruction du mode Commande ; un appui mémorisé pendant
    /// l'occupation démarrera comme tel.
    fn on_command_added(&mut self) -> Option<Effect> {
        let pressed_at = self.chord_pressed_at?;
        match self.stage {
            Stage::Recording(_)
                if !self.session_command
                    && self
                        .hold
                        .as_ref()
                        .is_some_and(|h| h.pressed_at == pressed_at) =>
            {
                self.session_command = true;
                Some(Effect::Upgrade)
            }
            Stage::Processing => {
                if let Some(pending) = self
                    .pending_press
                    .as_mut()
                    .filter(|p| p.pressed_at == pressed_at)
                {
                    pending.command = true;
                }
                None
            }
            _ => None,
        }
    }

    /// Échéance du relâchement différé, s'il y en a un ; pilote `recv_timeout`.
    fn grace_deadline(&self) -> Option<Instant> {
        self.pending_release.as_ref().map(|p| p.deadline)
    }

    /// Indique si la session actuelle (en enregistrement, ou mémorisée pour le vidage)
    /// survit à la touche : les relâchements sont alors ignorés et l'appui suivant la termine.
    fn is_locked(&self) -> bool {
        self.hold.as_ref().is_some_and(|h| h.locked)
            || self.pending_press.as_ref().is_some_and(|p| p.locked)
    }

    /// Un enregistrement est en cours et survit à sa touche (un appui bref, ou le mode bascule).
    fn is_recording_locked(&self) -> bool {
        matches!(self.stage, Stage::Recording(_)) && self.hold.as_ref().is_some_and(|h| h.locked)
    }

    fn on_input(&mut self, input: InputEvent, now: Instant) -> Option<Effect> {
        let pending_release_binding = self
            .pending_release
            .as_ref()
            .map(|pending| pending.binding_id.as_str());
        let held_binding = match &self.stage {
            Stage::Recording(id) => Some(id.as_str()),
            Stage::Processing => self.pending_press.as_ref().map(|p| p.binding_id.as_str()),
            Stage::Idle => None,
        };
        let hold_to_talk = input.mode != ShortcutActivation::Toggle && !self.is_locked();

        match classify_ptt_event(
            pending_release_binding,
            input.is_pressed,
            hold_to_talk,
            &input.binding_id,
            held_binding,
        ) {
            PttAction::CancelRelease => {
                self.pending_release = None;
                return None;
            }
            PttAction::DeferRelease => {
                self.pending_release = Some(PendingRelease {
                    hold_threshold: input.effective_hold_threshold(),
                    binding_id: input.binding_id,
                    hotkey_string: input.hotkey_string,
                    deadline: now + RELEASE_GRACE,
                    released_at: now,
                });
                return None;
            }
            PttAction::Passthrough => {}
        }

        // Anti-rebond des appuis en rafale (répétition de touche / double appui).
        // Les relâchements des modes à maintien sont différés plus haut pour absorber
        // l'auto-répétition X11. Les déclencheurs externes en sont exemptés : chacun est un
        // front voulu par l'intégration propre de l'utilisateur, et en ignorer un
        // désynchronise la parité de la bascule.
        if input.is_pressed && !input.external {
            if self
                .last_press
                .is_some_and(|t| now.duration_since(t) < DEBOUNCE)
            {
                debug!("Debounced press for '{}'", input.binding_id);
                return None;
            }
            self.last_press = Some(now);
        }

        // Un pipeline occupé ne peut pas accepter de changement de cycle de vie maintenant :
        // on classe l'entrée par rapport à l'appui éventuellement déjà mémorisé au lieu de
        // l'ignorer sans bruit.
        if let Stage::Processing = self.stage {
            // Un seul appui peut être mémorisé. Une fois qu'un raccourci l'a réclamé, les
            // entrées d'un autre raccourci sont ignorées (même règle qu'un autre raccourci
            // appuyé pendant l'enregistrement) plutôt que de remplacer sans bruit l'appui
            // mémorisé et de casser sa parité.
            if let Some(pending) = &self.pending_press {
                if pending.binding_id != input.binding_id {
                    debug!(
                        "Ignoring input for '{}': '{}' is already pending",
                        input.binding_id, pending.binding_id
                    );
                    return None;
                }
            }
            let remembered = self.pending_press.as_ref().map(|p| p.remembered());
            match classify_busy_input(input.is_pressed, input.mode, remembered) {
                BusyAction::Remember => {
                    debug!(
                        "Remembering press for '{}': pipeline busy",
                        input.binding_id
                    );
                    self.pending_press = Some(PendingPress {
                        // La bascule ne se termine jamais sur un relâchement : verrouillée dès le départ.
                        locked: input.mode == ShortcutActivation::Toggle,
                        command: false,
                        binding_id: input.binding_id,
                        hotkey_string: input.hotkey_string,
                        pressed_at: now,
                    });
                }
                BusyAction::Forget => {
                    debug!("Forgetting remembered press for '{}'", input.binding_id);
                    self.pending_press = None;
                }
                BusyAction::Ignore => {
                    debug!("Ignoring input for '{}': pipeline busy", input.binding_id);
                }
            }
            return None;
        }

        if input.is_pressed {
            match &self.stage {
                Stage::Idle => {
                    // La bascule ne se termine jamais sur un relâchement : verrouillée dès le départ.
                    let locked = input.mode == ShortcutActivation::Toggle;
                    return Some(self.begin_recording(
                        input.binding_id,
                        input.hotkey_string,
                        now,
                        locked,
                        false,
                    ));
                }
                Stage::Recording(id) if id == &input.binding_id => {
                    // Une session verrouillée se termine à l'appui suivant. En mode bascule,
                    // chaque appui la termine, même si l'enregistrement a commencé dans un
                    // mode à maintien (le réglage a changé en cours d'enregistrement) : sinon,
                    // seule la touche Échap pourrait l'arrêter.
                    if self.is_locked() || input.mode == ShortcutActivation::Toggle {
                        return Some(self.begin_processing(input.binding_id, input.hotkey_string));
                    }
                    // La touche est encore maintenue (son relâchement terminera cet
                    // enregistrement), donc un appui répété ne signifie rien.
                    debug!("Ignoring press for '{}': key is held", input.binding_id);
                }
                _ => debug!(
                    "Ignoring press for '{}': another binding is recording",
                    input.binding_id
                ),
            }
        } else if hold_to_talk
            && matches!(&self.stage, Stage::Recording(id) if id == &input.binding_id)
        {
            // Un relâchement qui n'a pas été différé (un autre est déjà en attente pour ce
            // raccourci) : on le résout immédiatement au lieu de l'ignorer.
            let threshold = input.effective_hold_threshold();
            return self.finish_hold(input.binding_id, input.hotkey_string, now, threshold);
        }
        None
    }

    /// La fenêtre `RELEASE_GRACE` s'est écoulée sans appui d'annulation : résout le
    /// relâchement différé par rapport à ce que tenait la touche de ce raccourci,
    /// l'enregistrement en cours ou un appui mémorisé pendant l'occupation.
    fn on_grace_expired(&mut self) -> Option<Effect> {
        let pending = self.pending_release.take()?;
        match &self.stage {
            Stage::Recording(id) if *id == pending.binding_id => self.finish_hold(
                pending.binding_id,
                pending.hotkey_string,
                pending.released_at,
                pending.hold_threshold,
            ),
            Stage::Processing => {
                self.finish_pending_hold(&pending);
                None
            }
            _ => None,
        }
    }

    /// Un appui mémorisé pendant l'occupation du pipeline a été réellement relâché,
    /// toujours avant le vidage. Un maintien complet n'a plus rien à lancer ; un appui
    /// bref met en file une session verrouillée que le vidage lancera, selon la même
    /// règle maintien ou appui bref que [`CoordinatorState::finish_hold`].
    fn finish_pending_hold(&mut self, release: &PendingRelease) {
        let Some(pending) = self
            .pending_press
            .as_mut()
            .filter(|p| p.binding_id == release.binding_id)
        else {
            return;
        };
        let held = release
            .released_at
            .saturating_duration_since(pending.pressed_at);
        if held < release.hold_threshold {
            debug!(
                "Tap ({held:?}) for '{}' while busy: will start locked on when the pipeline drains",
                release.binding_id
            );
            pending.locked = true;
        } else {
            debug!(
                "Forgetting remembered press for '{}': released after a {held:?} hold while busy",
                release.binding_id
            );
            self.pending_press = None;
        }
    }

    /// La touche qui a lancé l'enregistrement en cours a été réellement relâchée.
    /// Un maintien d'au moins `threshold` arrête l'enregistrement ; tout appui plus
    /// court était un appui bref, qui verrouille la session jusqu'à l'appui suivant.
    fn finish_hold(
        &mut self,
        binding_id: String,
        hotkey_string: String,
        released_at: Instant,
        threshold: Duration,
    ) -> Option<Effect> {
        let held = self
            .hold
            .as_ref()
            .map(|h| released_at.saturating_duration_since(h.pressed_at))
            // Sans suivi du maintien, impossible de distinguer un appui bref d'un maintien ;
            // arrêter est la lecture prudente (c'est ce que faisait toujours l'appui-pour-parler).
            .unwrap_or(Duration::MAX);
        if held >= threshold {
            return Some(self.begin_processing(binding_id, hotkey_string));
        }
        if let Some(hold) = &mut self.hold {
            debug!("Tap ({held:?}) for '{binding_id}': recording locked on until the next press");
            hold.locked = true;
        }
        None
    }

    fn on_cancel(&mut self, recording_was_active: bool) {
        self.pending_release = None;
        // Une annulation explicite abandonne aussi tout démarrage mémorisé : l'utilisateur
        // a demandé le silence, pas un enregistrement différé.
        self.pending_press = None;
        // Pas de réinitialisation pendant le traitement : on attend la fin du pipeline.
        if !matches!(self.stage, Stage::Processing)
            && (recording_was_active || matches!(self.stage, Stage::Recording(_)))
        {
            self.stage = Stage::Idle;
            self.hold = None;
        }
    }

    fn on_processing_finished(&mut self) -> Option<Effect> {
        self.stage = Stage::Idle;
        self.hold = None;
        let pending = self.pending_press.take()?;
        debug!(
            "Pipeline drained; starting remembered press for '{}'",
            pending.binding_id
        );
        Some(self.begin_recording(
            pending.binding_id,
            pending.hotkey_string,
            pending.pressed_at,
            pending.locked,
            pending.command,
        ))
    }

    /// Réconcilie le `Stage::Recording` optimiste une fois que l'exécuteur indique si
    /// l'enregistrement a réellement commencé (l'accès au micro peut être refusé).
    fn on_start_result(&mut self, binding_id: &str, started: bool) {
        if !started && matches!(&self.stage, Stage::Recording(id) if id == binding_id) {
            self.stage = Stage::Idle;
            self.hold = None;
        }
    }

    /// Transition optimiste vers `Recording` ; annulée via
    /// [`CoordinatorState::on_start_result`] si l'effet ne parvient pas à lancer
    /// réellement l'enregistrement.
    fn begin_recording(
        &mut self,
        binding_id: String,
        hotkey_string: String,
        pressed_at: Instant,
        locked: bool,
        command: bool,
    ) -> Effect {
        self.stage = Stage::Recording(binding_id.clone());
        self.hold = Some(Hold { pressed_at, locked });
        self.session_command = command;
        Effect::Start {
            binding_id,
            hotkey_string,
            command,
        }
    }

    fn begin_processing(&mut self, binding_id: String, hotkey_string: String) -> Effect {
        self.stage = Stage::Processing;
        self.hold = None;
        Effect::Stop {
            binding_id,
            hotkey_string,
        }
    }
}

/// Sérialise tous les événements du cycle de vie de la transcription sur un seul
/// thread, pour éliminer les situations de concurrence entre raccourcis clavier,
/// signaux et pipeline asynchrone transcription-collage. Le thread est une fine
/// enveloppe : il transmet les commandes au [`CoordinatorState`] pur et exécute les
/// [`Effect`]s renvoyés.
pub struct TranscriptionCoordinator {
    tx: Sender<Command>,
}

pub fn is_transcribe_binding(id: &str) -> bool {
    id == "transcribe"
        || id == "transcribe_with_post_process"
        || id == crate::voice::hotkey::COMMAND_BINDING
}

impl TranscriptionCoordinator {
    pub fn new(app: AppHandle) -> Self {
        let (tx, rx) = mpsc::channel();

        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut state = CoordinatorState::new();

                loop {
                    let cmd = if let Some(deadline) = state.grace_deadline() {
                        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                            Ok(cmd) => cmd,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                let was_locked = state.is_recording_locked();
                                if let Some(effect) = state.on_grace_expired() {
                                    run_effect(&app, &mut state, effect);
                                }
                                if !was_locked && state.is_recording_locked() {
                                    emit_recording_phase(&app, RecordingPhase::Locked);
                                }
                                continue;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match rx.recv() {
                            Ok(cmd) => cmd,
                            Err(_) => break,
                        }
                    };

                    let was_locked = state.is_recording_locked();
                    match cmd {
                        Command::Input(input) => {
                            // Les durées de maintien se mesurent de front à front
                            // grâce à l'horodatage de l'émetteur, donc le temps passé
                            // bloqué dans un effet précédent (initialisation du micro à
                            // la première activation) ne peut pas transformer un appui
                            // bref en maintien (#2089).
                            let now = input.received_at;
                            if let Some(effect) = state.on_chord_input(input, now) {
                                run_effect(&app, &mut state, effect);
                            }
                        }
                        Command::Cancel {
                            recording_was_active,
                        } => {
                            // Une annulation pendant la transcription termine aussi la prise.
                            let busy =
                                recording_was_active || matches!(state.stage, Stage::Processing);
                            state.on_cancel(recording_was_active);
                            if busy {
                                emit_recording_phase(&app, RecordingPhase::Cancelled);
                            }
                        }
                        Command::ProcessingFinished => {
                            if let Some(effect) = state.on_processing_finished() {
                                run_effect(&app, &mut state, effect);
                            }
                        }
                    }
                    if !was_locked && state.is_recording_locked() {
                        emit_recording_phase(&app, RecordingPhase::Locked);
                    }
                }
                debug!("Transcription coordinator exited");
            }));
            if let Err(e) = result {
                error!("Transcription coordinator panicked: {e:?}");
            }
        });

        Self { tx }
    }

    /// Envoie un événement d'entrée clavier pour un raccourci de transcription.
    /// `hold_threshold` ne compte que pour [`ShortcutActivation::HoldOrToggle`].
    pub fn send_input(
        &self,
        binding_id: &str,
        hotkey_string: &str,
        is_pressed: bool,
        mode: ShortcutActivation,
        hold_threshold: Duration,
    ) {
        self.send(
            binding_id,
            hotkey_string,
            is_pressed,
            mode,
            hold_threshold,
            false,
        );
    }

    /// Envoie un déclencheur externe (SIGUSR2, option de la CLI). Toujours un appui en
    /// bascule, toujours exempté d'anti-rebond : voir [`InputEvent::external`].
    pub fn send_external_input(&self, binding_id: &str, source: &str) {
        self.send(
            binding_id,
            source,
            true,
            ShortcutActivation::Toggle,
            Duration::ZERO,
            true,
        );
    }

    fn send(
        &self,
        binding_id: &str,
        hotkey_string: &str,
        is_pressed: bool,
        mode: ShortcutActivation,
        hold_threshold: Duration,
        external: bool,
    ) {
        if self
            .tx
            .send(Command::Input(InputEvent {
                binding_id: binding_id.to_string(),
                hotkey_string: hotkey_string.to_string(),
                is_pressed,
                mode,
                hold_threshold,
                external,
                received_at: Instant::now(),
            }))
            .is_err()
        {
            warn!("Transcription coordinator channel closed");
        }
    }

    pub fn notify_cancel(&self, recording_was_active: bool) {
        if self
            .tx
            .send(Command::Cancel {
                recording_was_active,
            })
            .is_err()
        {
            warn!("Transcription coordinator channel closed");
        }
    }

    pub fn notify_processing_finished(&self) {
        if self.tx.send(Command::ProcessingFinished).is_err() {
            warn!("Transcription coordinator channel closed");
        }
    }
}

fn run_effect(app: &AppHandle, state: &mut CoordinatorState, effect: Effect) {
    match effect {
        Effect::Start {
            binding_id,
            hotkey_string,
            command,
        } => {
            crate::actions::set_session_command(command);
            let started = start(app, &binding_id, &hotkey_string);
            state.on_start_result(&binding_id, started);
            if started {
                emit_recording_phase(app, RecordingPhase::Started);
            }
        }
        Effect::Stop {
            binding_id,
            hotkey_string,
        } => {
            stop(app, &binding_id, &hotkey_string);
            emit_recording_phase(app, RecordingPhase::Stopped);
        }
        Effect::Upgrade => crate::actions::upgrade_to_command_mode(app),
    }
}

/// Exécute un effet de démarrage ; renvoie si l'enregistrement a réellement commencé,
/// pour que la machine à états puisse annuler sa transition optimiste en cas d'échec.
fn start(app: &AppHandle, binding_id: &str, hotkey_string: &str) -> bool {
    let Some(action) = ACTION_MAP.get(binding_id) else {
        warn!("No action in ACTION_MAP for '{binding_id}'");
        return false;
    };
    action.start(app, binding_id, hotkey_string);
    let recording = app
        .try_state::<Arc<AudioRecordingManager>>()
        .is_some_and(|a| a.is_recording());
    if !recording {
        debug!("Start for '{binding_id}' did not begin recording; staying idle");
    }
    recording
}

fn stop(app: &AppHandle, binding_id: &str, hotkey_string: &str) {
    let Some(action) = ACTION_MAP.get(binding_id) else {
        warn!("No action in ACTION_MAP for '{binding_id}'");
        return;
    };
    action.stop(app, binding_id, hotkey_string);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_to_talk_release_while_recording_defers_release() {
        assert_eq!(
            classify_ptt_event(None, false, true, "transcribe", Some("transcribe")),
            PttAction::DeferRelease
        );
    }

    #[test]
    fn push_to_talk_press_matching_pending_release_cancels_release() {
        assert_eq!(
            classify_ptt_event(
                Some("transcribe"),
                true,
                true,
                "transcribe",
                Some("transcribe")
            ),
            PttAction::CancelRelease
        );
    }

    #[test]
    fn toggle_mode_press_and_release_pass_through() {
        assert_eq!(
            classify_ptt_event(
                Some("transcribe"),
                true,
                false,
                "transcribe",
                Some("transcribe")
            ),
            PttAction::Passthrough
        );
        assert_eq!(
            classify_ptt_event(None, false, false, "transcribe", Some("transcribe")),
            PttAction::Passthrough
        );
    }

    #[test]
    fn press_for_different_binding_than_pending_release_passes_through() {
        assert_eq!(
            classify_ptt_event(
                Some("transcribe"),
                true,
                true,
                "transcribe_with_post_process",
                Some("transcribe")
            ),
            PttAction::Passthrough
        );
    }

    #[test]
    fn press_matching_pending_release_cancels_without_recording_state() {
        assert_eq!(
            classify_ptt_event(Some("transcribe"), true, true, "transcribe", None),
            PttAction::CancelRelease
        );
    }

    // ---------------------------------------------------------------------
    // Classement des entrées pendant l'occupation du pipeline.
    //
    // Les déclencheurs de type bascule (SIGUSR2, options de la CLI, pédaliers qui
    // signalent les deux fronts) changent d'état à chaque front. Ignorer un appui qui
    // arrive pendant que le pipeline précédent traite encore désynchronise la parité :
    // le front suivant lance alors un enregistrement que personne n'arrêtera, et la
    // barre attend une entrée alors que le bouton est relâché depuis longtemps.
    // ---------------------------------------------------------------------

    #[test]
    fn toggle_press_during_processing_remembers_start() {
        assert_eq!(
            classify_busy_input(true, ShortcutActivation::Toggle, None),
            BusyAction::Remember
        );
    }

    #[test]
    fn second_toggle_press_during_processing_forgets_press() {
        assert_eq!(
            classify_busy_input(true, ShortcutActivation::Toggle, Some(Remembered::Locked)),
            BusyAction::Forget
        );
    }

    #[test]
    fn toggle_release_during_processing_is_ignored() {
        assert_eq!(
            classify_busy_input(false, ShortcutActivation::Toggle, None),
            BusyAction::Ignore
        );
        assert_eq!(
            classify_busy_input(false, ShortcutActivation::Toggle, Some(Remembered::Locked)),
            BusyAction::Ignore
        );
    }

    #[test]
    fn hold_modes_classify_busy_inputs_by_pending_state() {
        let cases = [
            (true, None, BusyAction::Remember),
            (true, Some(Remembered::Held), BusyAction::Ignore),
            (true, Some(Remembered::Locked), BusyAction::Forget),
            (false, None, BusyAction::Ignore),
            (false, Some(Remembered::Held), BusyAction::Ignore),
            (false, Some(Remembered::Locked), BusyAction::Ignore),
        ];

        for mode in [
            ShortcutActivation::PushToTalk,
            ShortcutActivation::HoldOrToggle,
        ] {
            for (is_pressed, remembered, expected) in cases {
                assert_eq!(classify_busy_input(is_pressed, mode, remembered), expected);
            }
        }
    }

    /// Parité de la bascule sur une période d'occupation : un nombre impair d'appuis
    /// mémorise un démarrage, chaque appui supplémentaire désactive puis réactive
    /// l'appui mémorisé.
    #[test]
    fn toggle_presses_alternate_remember_and_forget_while_busy() {
        let mut remembered = None;
        for expected in [
            BusyAction::Remember,
            BusyAction::Forget,
            BusyAction::Remember,
        ] {
            let action = classify_busy_input(true, ShortcutActivation::Toggle, remembered);
            assert_eq!(action, expected);
            remembered = (action == BusyAction::Remember).then_some(Remembered::Locked);
        }
        assert!(remembered.is_some());
    }

    // ---------------------------------------------------------------------
    // Couverture de régression au niveau des séquences pour le ticket #1539.
    //
    // Avec l'auto-répétition des touches de X11, maintenir une touche
    // d'appui-pour-parler n'émet pas un seul long appui. Cela émet l'appui initial,
    // suivi d'un flot de paires relâchement/appui synthétisées, puis d'un seul vrai
    // relâchement quand la touche remonte. Avant le correctif, chaque relâchement
    // synthétisé passait directement et arrêtait l'enregistrement : maintenir la touche
    // faisait « basculer rapidement » l'enregistrement. Le correctif diffère chaque
    // relâchement pendant une courte fenêtre de grâce et l'annule quand l'appui
    // d'auto-répétition correspondant arrive.
    //
    // Les tests unitaires ci-dessus vérifient les classificateurs isolément. Le banc
    // ci-dessous pilote le vrai `CoordinatorState` sur des séquences d'événements
    // complètes (les mêmes gestionnaires `on_input` / `on_grace_expired` que fait
    // tourner le thread du coordinateur), pour qu'une rafale puisse être exercée de
    // façon déterministe sans AppHandle Tauri ni vraies minuteries, et que les tests
    // ne puissent jamais s'écarter des transitions de production.
    // ---------------------------------------------------------------------

    const BINDING: &str = "transcribe";

    #[derive(Clone, Copy)]
    enum Ev {
        /// Un appui de touche (vrai appui initial ou appui d'auto-répétition synthétisé).
        Press,
        /// Un relâchement de touche (relâchement d'auto-répétition synthétisé ou vrai relâchement).
        Release,
        /// La fenêtre `RELEASE_GRACE` s'est écoulée sans appui d'annulation.
        Grace,
    }

    struct DriveResult {
        starts: u32,
        stops: u32,
        stage: Stage,
    }

    fn ptt_input(is_pressed: bool) -> InputEvent {
        InputEvent {
            binding_id: BINDING.to_string(),
            hotkey_string: BINDING.to_string(),
            is_pressed,
            mode: ShortcutActivation::PushToTalk,
            hold_threshold: Duration::ZERO,
            external: false,
            received_at: Instant::now(),
        }
    }

    /// Fournit une séquence d'événements à un vrai [`CoordinatorState`] comme le ferait
    /// le thread du coordinateur ; les effets sont comptés au lieu d'être exécutés.
    fn drive(events: &[Ev]) -> DriveResult {
        let mut state = CoordinatorState::new();
        let mut clock = Instant::now();
        let mut starts = 0u32;
        let mut stops = 0u32;

        for ev in events {
            // Les événements d'auto-répétition arrivent à quelques ms d'écart, bien en deçà de DEBOUNCE.
            clock += Duration::from_millis(5);

            let effect = match ev {
                Ev::Grace => state.on_grace_expired(),
                Ev::Press | Ev::Release => {
                    state.on_input(ptt_input(matches!(ev, Ev::Press)), clock)
                }
            };
            match effect {
                Some(Effect::Start { .. }) => starts += 1,
                Some(Effect::Stop { .. }) => stops += 1,
                Some(Effect::Upgrade) | None => {}
            }
        }

        DriveResult {
            starts,
            stops,
            stage: state.stage,
        }
    }

    /// Appui initial plus plusieurs paires relâchement/appui synthétisées, comme X11 en
    /// émet pendant qu'une touche d'appui-pour-parler est maintenue.
    fn autorepeat_burst() -> Vec<Ev> {
        let mut events = vec![Ev::Press];
        for _ in 0..6 {
            events.push(Ev::Release);
            events.push(Ev::Press);
        }
        events
    }

    /// Régression pour #1539 : une rafale de paires relâchement/appui d'auto-répétition
    /// X11 ne doit pas arrêter l'enregistrement. Avant le correctif, le premier
    /// relâchement synthétisé arrêtait aussitôt l'enregistrement (stops == 1, l'étape
    /// quittait Recording), ce qui produisait les bascules rapides. Avec le correctif,
    /// les relâchements sont regroupés et l'enregistrement reste actif sans interruption
    /// pendant toute la rafale.
    #[test]
    fn x11_autorepeat_burst_does_not_toggle_recording() {
        let result = drive(&autorepeat_burst());
        assert_eq!(result.starts, 1, "recording should start exactly once");
        assert_eq!(
            result.stops, 0,
            "synthesized auto-repeat releases must not stop recording mid-burst"
        );
        assert_eq!(
            result.stage,
            Stage::Recording(BINDING.to_string()),
            "recording must remain active across the entire auto-repeat burst"
        );
    }

    /// Complète le test de rafale : une fois la touche vraiment relâchée et la fenêtre
    /// de grâce écoulée sans nouvel appui, l'enregistrement s'arrête exactement une
    /// fois. Cela prouve que l'anti-rebond ne regroupe que les relâchements synthétisés,
    /// sans bloquer le coordinateur ni avaler le vrai relâchement.
    #[test]
    fn genuine_release_after_grace_stops_recording_once() {
        let mut events = autorepeat_burst();
        events.push(Ev::Release); // vrai relâchement
        events.push(Ev::Grace); // la fenêtre de grâce s'écoule, sans appui d'annulation
        let result = drive(&events);
        assert_eq!(result.starts, 1, "recording should start exactly once");
        assert_eq!(
            result.stops, 1,
            "a genuine release should stop recording exactly once"
        );
        assert_eq!(result.stage, Stage::Processing);
    }

    // ---------------------------------------------------------------------
    // Couverture, au niveau des séquences, des chemins d'occupation du pipeline et
    // d'annulation, pilotés par la vraie machine.
    // ---------------------------------------------------------------------

    /// Un appui d'appui-pour-parler pendant l'occupation du pipeline est mémorisé et
    /// lance l'enregistrement une fois le pipeline vidé.
    #[test]
    fn press_during_processing_starts_after_drain() {
        let mut state = CoordinatorState::new();
        let now = Instant::now();

        let effect = state.on_input(ptt_input(true), now);
        assert!(matches!(effect, Some(Effect::Start { .. })));

        let effect = state.on_input(ptt_input(false), now + Duration::from_millis(100));
        assert!(effect.is_none(), "release should be deferred, not fired");

        let effect = state.on_grace_expired();
        assert!(matches!(effect, Some(Effect::Stop { .. })));

        let effect = state.on_input(ptt_input(true), now + Duration::from_millis(200));
        assert!(effect.is_none(), "busy pipeline must remember, not start");

        let effect = state.on_processing_finished();
        assert!(
            matches!(effect, Some(Effect::Start { .. })),
            "remembered press should start once the pipeline drains"
        );
    }

    /// Deux appuis en bascule dans une même période d'occupation s'annulent : rien ne
    /// démarre quand le pipeline se vide (parité de la bascule).
    #[test]
    fn toggle_presses_during_processing_net_noop_after_drain() {
        let mut state = CoordinatorState::new();
        let now = Instant::now();

        let effect = state.on_input(ptt_input(true), now);
        assert!(matches!(effect, Some(Effect::Start { .. })));
        let effect = state.on_input(ptt_input(false), now + Duration::from_millis(100));
        assert!(effect.is_none());
        let effect = state.on_grace_expired();
        assert!(matches!(effect, Some(Effect::Stop { .. })));

        let toggle = |state: &mut CoordinatorState, at: Instant| {
            state.on_input(
                InputEvent {
                    binding_id: BINDING.to_string(),
                    hotkey_string: BINDING.to_string(),
                    is_pressed: true,
                    mode: ShortcutActivation::Toggle,
                    hold_threshold: Duration::ZERO,
                    external: true,
                    received_at: at,
                },
                at,
            )
        };

        let effect = toggle(&mut state, now + Duration::from_millis(200));
        assert!(effect.is_none());
        let effect = toggle(&mut state, now + Duration::from_millis(300));
        assert!(effect.is_none());

        let effect = state.on_processing_finished();
        assert!(
            effect.is_none(),
            "even number of busy toggle presses must not start recording"
        );
        assert_eq!(state.stage, Stage::Idle);
    }

    /// Une annulation pendant le traitement abandonne un appui mémorisé : le pipeline
    /// se vide jusqu'à l'inactivité et rien ne démarre.
    #[test]
    fn cancel_during_processing_drops_remembered_press() {
        let mut state = CoordinatorState::new();
        let now = Instant::now();

        let effect = state.on_input(ptt_input(true), now);
        assert!(matches!(effect, Some(Effect::Start { .. })));
        let effect = state.on_input(ptt_input(false), now + Duration::from_millis(100));
        assert!(effect.is_none());
        let effect = state.on_grace_expired();
        assert!(matches!(effect, Some(Effect::Stop { .. })));

        let effect = state.on_input(ptt_input(true), now + Duration::from_millis(200));
        assert!(effect.is_none());

        state.on_cancel(false);
        assert_eq!(
            state.stage,
            Stage::Processing,
            "cancel must not reset mid-processing — the pipeline still finishes"
        );

        let effect = state.on_processing_finished();
        assert!(
            effect.is_none(),
            "cancelled session must not spawn a deferred recording"
        );
        assert_eq!(state.stage, Stage::Idle);
    }

    fn toggle_input(external: bool) -> InputEvent {
        toggle_input_for(BINDING, external)
    }

    fn toggle_input_for(binding_id: &str, external: bool) -> InputEvent {
        InputEvent {
            binding_id: binding_id.to_string(),
            hotkey_string: binding_id.to_string(),
            is_pressed: true,
            mode: ShortcutActivation::Toggle,
            hold_threshold: Duration::ZERO,
            external,
            received_at: Instant::now(),
        }
    }

    /// Démarre et arrête un enregistrement en bascule pour que la machine reste en `Processing`.
    fn drive_into_processing(state: &mut CoordinatorState, now: Instant) {
        let effect = state.on_input(toggle_input(true), now);
        assert!(matches!(effect, Some(Effect::Start { .. })));
        let effect = state.on_input(toggle_input(true), now + Duration::from_millis(100));
        assert!(matches!(effect, Some(Effect::Stop { .. })));
        assert_eq!(state.stage, Stage::Processing);
    }

    const OTHER_BINDING: &str = "transcribe_with_post_process";

    /// Un seul appui peut être en attente. Une fois qu'un raccourci l'a réclamé, une
    /// bascule d'un autre raccourci est ignorée (comme pendant l'enregistrement) au lieu
    /// de remplacer l'appui mémorisé, pour que la parité du raccourci en attente tienne :
    /// deux bascules de transcription s'annulent toujours.
    #[test]
    fn different_binding_does_not_replace_pending_press() {
        let mut state = CoordinatorState::new();
        let now = Instant::now();
        drive_into_processing(&mut state, now);

        let at = |ms| now + Duration::from_millis(ms);
        assert!(state.on_input(toggle_input(true), at(200)).is_none());
        assert!(state
            .on_input(toggle_input_for(OTHER_BINDING, true), at(300))
            .is_none());
        assert!(state.on_input(toggle_input(true), at(400)).is_none());

        let effect = state.on_processing_finished();
        assert!(
            effect.is_none(),
            "two transcribe toggles net to no-op; the ignored post-process toggle must not start"
        );
        assert_eq!(state.stage, Stage::Idle);
    }

    /// Le raccourci qui a réclamé l'appui en attente est celui qui démarre au vidage,
    /// quels que soient les autres raccourcis basculés entre-temps.
    #[test]
    fn drain_starts_the_pending_binding_not_a_later_one() {
        let mut state = CoordinatorState::new();
        let now = Instant::now();
        drive_into_processing(&mut state, now);

        let at = |ms| now + Duration::from_millis(ms);
        assert!(state.on_input(toggle_input(true), at(200)).is_none());
        assert!(state
            .on_input(toggle_input_for(OTHER_BINDING, true), at(300))
            .is_none());

        match state.on_processing_finished() {
            Some(Effect::Start { binding_id, .. }) => assert_eq!(binding_id, BINDING),
            other => panic!("expected Start for '{BINDING}', got {other:?}"),
        }
    }

    /// Les déclencheurs externes se déclenchent à chaque front par conception (par
    /// exemple SIGUSR2 envoyé à l'appui et au relâchement). Deux fronts dans la fenêtre
    /// d'anti-rebond doivent tous deux être pris en compte, sinon la parité se
    /// désynchronise et l'enregistrement reste bloqué en marche.
    #[test]
    fn external_edges_inside_debounce_window_are_not_dropped() {
        let mut state = CoordinatorState::new();
        let now = Instant::now();

        let effect = state.on_input(toggle_input(true), now);
        assert!(matches!(effect, Some(Effect::Start { .. })));

        let effect = state.on_input(toggle_input(true), now + Duration::from_millis(5));
        assert!(
            matches!(effect, Some(Effect::Stop { .. })),
            "second external edge inside DEBOUNCE must stop the recording"
        );
        assert_eq!(state.stage, Stage::Processing);
    }

    /// Les appuis du clavier physique gardent l'anti-rebond : une répétition dans la
    /// fenêtre est toujours ignorée et l'enregistrement reste actif.
    #[test]
    fn keyboard_press_inside_debounce_window_is_still_dropped() {
        let mut state = CoordinatorState::new();
        let now = Instant::now();

        let effect = state.on_input(toggle_input(false), now);
        assert!(matches!(effect, Some(Effect::Start { .. })));

        let effect = state.on_input(toggle_input(false), now + Duration::from_millis(5));
        assert!(
            effect.is_none(),
            "keyboard repeat inside DEBOUNCE must be debounced"
        );
        assert_eq!(state.stage, Stage::Recording(BINDING.to_string()));
    }

    /// Si l'effet de démarrage ne parvient pas à lancer l'enregistrement (par exemple
    /// accès au micro refusé), la transition optimiste revient à l'inactivité.
    #[test]
    fn failed_start_rolls_back_to_idle() {
        let mut state = CoordinatorState::new();

        let effect = state.on_input(ptt_input(true), Instant::now());
        assert!(matches!(effect, Some(Effect::Start { .. })));

        state.on_start_result(BINDING, false);
        assert_eq!(state.stage, Stage::Idle);
    }

    // ---------------------------------------------------------------------
    // Maintien ou bascule (le mode combiné de #147) et les deux anciens modes,
    // pilotés par la vraie machine sur une horloge synthétique. L'enregistrement
    // démarre à l'appui dans tous les modes ; les tests fixent la façon dont chaque
    // mode le termine.
    // ---------------------------------------------------------------------

    const HOLD_THRESHOLD: Duration = Duration::from_millis(300);

    fn input(mode: ShortcutActivation, is_pressed: bool) -> InputEvent {
        InputEvent {
            binding_id: BINDING.to_string(),
            hotkey_string: BINDING.to_string(),
            is_pressed,
            mode,
            hold_threshold: HOLD_THRESHOLD,
            external: false,
            received_at: Instant::now(),
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Maintien ou bascule : une touche maintenue au-delà du seuil est un
    /// appui-pour-parler, et le relâchement (différé) arrête l'enregistrement.
    #[test]
    fn hold_or_toggle_long_hold_stops_on_release() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        assert!(matches!(
            state.on_input(input(mode, true), t0),
            Some(Effect::Start { .. })
        ));
        assert!(state.on_input(input(mode, false), t0 + ms(800)).is_none());
        assert!(
            matches!(state.on_grace_expired(), Some(Effect::Stop { .. })),
            "an 800ms hold must stop when its release grace elapses"
        );
        assert_eq!(state.stage, Stage::Processing);
    }

    /// Maintien ou bascule : un appui bref garde l'enregistrement (verrouillé) ; l'appui suivant arrête.
    #[test]
    fn hold_or_toggle_tap_locks_recording_until_next_press() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        assert!(matches!(
            state.on_input(input(mode, true), t0),
            Some(Effect::Start { .. })
        ));
        assert!(state.on_input(input(mode, false), t0 + ms(120)).is_none());
        assert!(
            state.on_grace_expired().is_none(),
            "a 120ms tap must not stop recording"
        );
        assert_eq!(state.stage, Stage::Recording(BINDING.to_string()));
        assert!(state.is_locked());

        // Quelques secondes plus tard, l'utilisateur appuie de nouveau pour terminer.
        assert!(matches!(
            state.on_input(input(mode, true), t0 + ms(5000)),
            Some(Effect::Stop { .. })
        ));
        assert_eq!(state.stage, Stage::Processing);
        // Le relâchement de cet appui d'arrêt tombe dans la période d'occupation et est
        // ignoré, donc rien n'est mémorisé pour le vidage.
        assert!(state.on_input(input(mode, false), t0 + ms(5080)).is_none());
        assert!(state.on_processing_finished().is_none());
        assert_eq!(state.stage, Stage::Idle);
    }

    /// Régression pour #2089 : la première activation après le démarrage bloque le
    /// thread du coordinateur dans `Effect::Start` pendant l'initialisation du micro
    /// (environ 400 ms dans le signalement). Un appui bref dont le relâchement est en
    /// file derrière ce blocage doit quand même être reconnu comme un appui bref. La
    /// boucle mesure donc le maintien à partir des horodatages `received_at` de
    /// l'émetteur (de front à front), jamais à partir de son propre moment de retrait
    /// de la file ; ce test pilote la machine avec exactement ces horodatages. Avant le
    /// correctif, le relâchement était horodaté au retrait de la file, après
    /// l'initialisation : un appui bref de 150 ms dépassait le seuil de 300 ms,
    /// l'enregistrement tout juste lancé s'arrêtait aussitôt, et la transcription
    /// revenait vide.
    #[test]
    fn auto_mode_tap_survives_first_activation_start_latency() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        let mut press = input(mode, true);
        press.received_at = t0;
        assert!(matches!(
            state.on_input(press, t0),
            Some(Effect::Start { .. })
        ));

        // L'utilisateur fait un appui bref : la touche remonte vraiment au bout de 150 ms,
        // pendant que le coordinateur est encore bloqué dans l'initialisation du micro. Le
        // relâchement porte l'heure du front, pas l'heure bien plus tardive du retrait de la file.
        let mut release = input(mode, false);
        release.received_at = t0 + ms(150);
        assert!(state.on_input(release, t0 + ms(150)).is_none());
        assert!(
            state.on_grace_expired().is_none(),
            "a 150ms tap measured edge-to-edge must not stop the recording"
        );
        assert_eq!(state.stage, Stage::Recording(BINDING.to_string()));
        assert!(state.is_locked(), "the tap must lock the session on");

        // C'est l'appui suivant, bien après le vidage de ce démarrage vide, qui termine
        // la session, selon la sémantique de l'appui bref.
        let mut stop_press = input(mode, true);
        stop_press.received_at = t0 + ms(5000);
        assert!(matches!(
            state.on_input(stop_press, t0 + ms(5000)),
            Some(Effect::Stop { .. })
        ));
    }

    /// Maintien ou bascule : une session verrouillée ignore les relâchements isolés ;
    /// seul un appui la termine.
    #[test]
    fn hold_or_toggle_locked_session_ignores_release() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        state.on_input(input(mode, true), t0);
        state.on_input(input(mode, false), t0 + ms(100));
        assert!(state.on_grace_expired().is_none());
        assert!(state.is_locked());

        assert!(state.on_input(input(mode, false), t0 + ms(900)).is_none());
        assert!(
            state.grace_deadline().is_none(),
            "no release may be deferred once locked"
        );
        assert_eq!(state.stage, Stage::Recording(BINDING.to_string()));
    }

    /// Maintien ou bascule : tant que la touche est vraiment maintenue, les appuis
    /// supplémentaires n'arrêtent pas l'enregistrement (c'est le rôle du relâchement).
    #[test]
    fn hold_or_toggle_press_while_held_is_ignored() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        state.on_input(input(mode, true), t0);
        assert!(state.on_input(input(mode, true), t0 + ms(400)).is_none());
        assert_eq!(state.stage, Stage::Recording(BINDING.to_string()));
        assert!(!state.is_locked());
    }

    /// Maintien ou bascule avec l'auto-répétition X11 : les paires relâchement/appui
    /// synthétisées ne doivent pas être prises pour des appuis brefs. Le maintien est
    /// mesuré de l'appui d'origine jusqu'au vrai relâchement.
    #[test]
    fn hold_or_toggle_autorepeat_burst_is_one_long_hold() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        let mut clock = t0;

        assert!(matches!(
            state.on_input(input(mode, true), clock),
            Some(Effect::Start { .. })
        ));
        // Environ 600 ms de paires d'auto-répétition à quelques ms d'écart.
        for _ in 0..60 {
            clock += ms(5);
            assert!(state.on_input(input(mode, false), clock).is_none());
            clock += ms(5);
            assert!(state.on_input(input(mode, true), clock).is_none());
            assert!(
                state.grace_deadline().is_none(),
                "auto-repeat press must cancel the deferred release"
            );
        }
        assert!(!state.is_locked(), "no tap may be classified mid-burst");

        clock += ms(5);
        assert!(state.on_input(input(mode, false), clock).is_none());
        assert!(
            matches!(state.on_grace_expired(), Some(Effect::Stop { .. })),
            "the genuine release after a ~600ms hold must stop recording"
        );
    }

    /// Maintien ou bascule : un appui mémorisé pendant la période d'occupation est
    /// mesuré depuis le vrai appui, donc un maintien à cheval sur le vidage compte
    /// toujours comme un maintien quand il est relâché peu après le vrai début de
    /// l'enregistrement.
    #[test]
    fn hold_or_toggle_remembered_press_measures_hold_from_real_key_down() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        // Session précédente : maintien, relâchement, arrêt → Processing.
        state.on_input(input(mode, true), t0);
        state.on_input(input(mode, false), t0 + ms(800));
        assert!(matches!(
            state.on_grace_expired(),
            Some(Effect::Stop { .. })
        ));

        // Nouvel appui pendant l'occupation ; toujours maintenu quand le pipeline se vide 700 ms plus tard.
        assert!(state.on_input(input(mode, true), t0 + ms(1000)).is_none());
        assert!(matches!(
            state.on_processing_finished(),
            Some(Effect::Start { .. })
        ));
        // Relâché 100 ms après le début de l'enregistrement, mais 800 ms après l'appui.
        assert!(state.on_input(input(mode, false), t0 + ms(1800)).is_none());
        assert!(
            matches!(state.on_grace_expired(), Some(Effect::Stop { .. })),
            "held 800ms overall: must stop, not lock"
        );
    }

    /// Bascule : les relâchements n'arrêtent jamais, l'appui suivant arrête. (La bascule
    /// est la machine combinée avec la session verrouillée dès le départ.)
    #[test]
    fn toggle_mode_ignores_release_and_stops_on_next_press() {
        let mode = ShortcutActivation::Toggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        assert!(matches!(
            state.on_input(input(mode, true), t0),
            Some(Effect::Start { .. })
        ));
        assert!(state.is_locked());
        assert!(state.on_input(input(mode, false), t0 + ms(100)).is_none());
        assert!(
            state.grace_deadline().is_none(),
            "toggle never defers releases"
        );
        assert!(state.on_input(input(mode, false), t0 + ms(3000)).is_none());
        assert!(matches!(
            state.on_input(input(mode, true), t0 + ms(4000)),
            Some(Effect::Stop { .. })
        ));
    }

    /// Appui-pour-parler : même un appui très court s'arrête au relâchement ; ce mode
    /// n'a pas de verrouillage par appui bref (seuil de maintien nul).
    #[test]
    fn push_to_talk_short_press_still_stops_on_release() {
        let mode = ShortcutActivation::PushToTalk;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        assert!(matches!(
            state.on_input(input(mode, true), t0),
            Some(Effect::Start { .. })
        ));
        assert!(state.on_input(input(mode, false), t0 + ms(40)).is_none());
        assert!(matches!(
            state.on_grace_expired(),
            Some(Effect::Stop { .. })
        ));
    }

    /// Une annulation (Échap) pendant une session maintien ou bascule verrouillée
    /// réinitialise proprement, pour que l'appui suivant lance un nouvel enregistrement
    /// au lieu d'arrêter un enregistrement mort.
    #[test]
    fn hold_or_toggle_cancel_clears_locked_session() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        state.on_input(input(mode, true), t0);
        state.on_input(input(mode, false), t0 + ms(100));
        assert!(state.on_grace_expired().is_none());
        assert!(state.is_locked());

        state.on_cancel(true);
        assert_eq!(state.stage, Stage::Idle);
        assert!(!state.is_locked());
        assert!(matches!(
            state.on_input(input(mode, true), t0 + ms(2000)),
            Some(Effect::Start { .. })
        ));
    }

    /// Passer en bascule pendant un enregistrement en maintien non verrouillé ne doit
    /// pas le laisser en plan : en mode bascule, un appui arrête toujours.
    #[test]
    fn toggle_press_stops_recording_started_as_hold() {
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();

        state.on_input(input(ShortcutActivation::HoldOrToggle, true), t0);
        assert!(!state.is_locked());
        assert!(matches!(
            state.on_input(input(ShortcutActivation::Toggle, true), t0 + ms(2000)),
            Some(Effect::Stop { .. })
        ));
    }

    // Distinction maintien ou appui bref pendant que la transcription précédente est en cours.
    fn hold_or_toggle_into_processing(state: &mut CoordinatorState, t0: Instant) {
        let mode = ShortcutActivation::HoldOrToggle;
        assert!(matches!(
            state.on_input(input(mode, true), t0),
            Some(Effect::Start { .. })
        ));
        assert!(state.on_input(input(mode, false), t0 + ms(800)).is_none());
        assert!(matches!(
            state.on_grace_expired(),
            Some(Effect::Stop { .. })
        ));
        assert_eq!(state.stage, Stage::Processing);
    }

    #[test]
    fn hold_or_toggle_tap_during_processing_queues_locked_start() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        hold_or_toggle_into_processing(&mut state, t0);

        assert!(state.on_input(input(mode, true), t0 + ms(1000)).is_none());
        assert!(state.on_input(input(mode, false), t0 + ms(1100)).is_none());
        assert!(state.on_grace_expired().is_none());
        assert!(state.is_locked(), "a busy tap should queue a locked start");
        assert!(matches!(
            state.on_processing_finished(),
            Some(Effect::Start { .. })
        ));
        assert!(state.is_locked());
    }

    #[test]
    fn hold_or_toggle_completed_hold_during_processing_nets_noop() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        hold_or_toggle_into_processing(&mut state, t0);

        assert!(state.on_input(input(mode, true), t0 + ms(1000)).is_none());
        assert!(state.on_input(input(mode, false), t0 + ms(1600)).is_none());
        assert!(state.on_grace_expired().is_none());
        assert!(!state.is_locked());

        assert!(
            state.on_processing_finished().is_none(),
            "a 600ms hold that ended before the drain has nothing left to start"
        );
        assert_eq!(state.stage, Stage::Idle);
    }

    #[test]
    fn hold_or_toggle_two_taps_during_processing_net_noop() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        hold_or_toggle_into_processing(&mut state, t0);

        assert!(state.on_input(input(mode, true), t0 + ms(1000)).is_none());
        assert!(state.on_input(input(mode, false), t0 + ms(1100)).is_none());
        assert!(state.on_grace_expired().is_none());
        assert!(state.is_locked());

        assert!(state.on_input(input(mode, true), t0 + ms(1500)).is_none());
        assert!(
            !state.is_locked(),
            "the second tap's press forgets the queued tap"
        );
        assert!(state.on_input(input(mode, false), t0 + ms(1600)).is_none());
        assert!(state.grace_deadline().is_none());

        assert!(state.on_processing_finished().is_none());
        assert_eq!(state.stage, Stage::Idle);
    }

    #[test]
    fn ptt_tap_inside_busy_window_nets_noop() {
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        hold_or_toggle_into_processing(&mut state, t0);

        assert!(state.on_input(ptt_input(true), t0 + ms(1000)).is_none());
        assert!(state.on_input(ptt_input(false), t0 + ms(1040)).is_none());
        assert!(state.on_grace_expired().is_none());
        assert!(state.on_processing_finished().is_none());
    }

    /// Le pipeline se vide pendant les 50 ms de grâce d'un appui bref en période
    /// d'occupation : l'enregistrement démarre d'abord (non verrouillé, depuis le vrai
    /// appui), puis la grâce se résout sur l'enregistrement en cours et le verrouille,
    /// comme l'appui bref qu'il était.
    #[test]
    fn hold_or_toggle_drain_inside_busy_release_grace_still_classifies_tap() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        hold_or_toggle_into_processing(&mut state, t0);

        assert!(state.on_input(input(mode, true), t0 + ms(1000)).is_none());
        assert!(state.on_input(input(mode, false), t0 + ms(1100)).is_none());
        assert!(matches!(
            state.on_processing_finished(),
            Some(Effect::Start { .. })
        ));
        assert!(!state.is_locked());

        assert!(state.on_grace_expired().is_none());
        assert!(state.is_locked(), "the deferred 100ms release is a tap");
    }

    /// Auto-répétition X11 pendant l'occupation, touche encore maintenue au vidage :
    /// l'enregistrement démarre mesuré depuis le premier appui, pas depuis le dernier
    /// appui synthétisé avant le vidage. Relâché 400 ms après le vrai appui mais
    /// seulement environ 100 ms après le vidage : c'est un maintien, donc il doit
    /// arrêter au lieu de verrouiller.
    #[test]
    fn hold_or_toggle_autorepeat_burst_straddling_drain_measures_from_first_press() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        hold_or_toggle_into_processing(&mut state, t0);

        let mut clock = t0 + ms(1000);
        assert!(state.on_input(input(mode, true), clock).is_none());
        for _ in 0..30 {
            clock += ms(5);
            assert!(state.on_input(input(mode, false), clock).is_none());
            clock += ms(5);
            assert!(state.on_input(input(mode, true), clock).is_none());
            assert!(state.grace_deadline().is_none());
        }

        // Vidage vers t0 + 1300 ms avec la touche encore enfoncée.
        assert!(matches!(
            state.on_processing_finished(),
            Some(Effect::Start { .. })
        ));
        assert!(!state.is_locked());

        for _ in 0..10 {
            clock += ms(5);
            assert!(state.on_input(input(mode, false), clock).is_none());
            clock += ms(5);
            assert!(state.on_input(input(mode, true), clock).is_none());
        }
        assert_eq!(clock, t0 + ms(1400));
        assert!(state.on_input(input(mode, false), clock).is_none());
        assert!(
            matches!(state.on_grace_expired(), Some(Effect::Stop { .. })),
            "held 400ms since the real key-down: must stop, not lock"
        );
        assert_eq!(state.stage, Stage::Processing);
    }

    // ---------------------------------------------------------------------
    // Voice : Ctrl+Win et Ctrl+Win+Shift fusionnés en un seul appui.
    // ---------------------------------------------------------------------

    fn chord(binding: &str, mode: ShortcutActivation, is_pressed: bool) -> InputEvent {
        InputEvent {
            binding_id: binding.to_string(),
            hotkey_string: binding.to_string(),
            is_pressed,
            mode,
            hold_threshold: HOLD_THRESHOLD,
            external: false,
            received_at: Instant::now(),
        }
    }

    const CMD: &str = crate::voice::hotkey::COMMAND_BINDING;

    #[test]
    fn shift_added_to_a_held_dictation_upgrades_it_and_the_hold_stops_it() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        assert!(matches!(
            state.on_chord_input(chord(BINDING, mode, true), t0),
            Some(Effect::Start { command: false, .. })
        ));
        // Shift 40 ms plus tard : dans la fenêtre d'anti-rebond, ne doit pas être perdu.
        assert_eq!(
            state.on_chord_input(chord(CMD, mode, true), t0 + ms(40)),
            Some(Effect::Upgrade)
        );
        assert!(state.session_command);
        assert!(state
            .on_chord_input(chord(CMD, mode, false), t0 + ms(900))
            .is_none());
        assert!(state
            .on_chord_input(chord(BINDING, mode, false), t0 + ms(920))
            .is_none());
        assert!(matches!(
            state.on_grace_expired(),
            Some(Effect::Stop { ref binding_id, .. }) if binding_id == BINDING
        ));
    }

    #[test]
    fn a_tap_of_the_command_chord_locks_a_command_recording() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        assert!(matches!(
            state.on_chord_input(chord(CMD, mode, true), t0),
            Some(Effect::Start { command: true, ref binding_id, .. }) if binding_id == BINDING
        ));
        assert!(state
            .on_chord_input(chord(CMD, mode, false), t0 + ms(120))
            .is_none());
        assert!(state.on_grace_expired().is_none());
        assert!(state.is_recording_locked());
        // Ctrl+Win seul l'arrête, comme tout appui sur l'accord.
        assert!(matches!(
            state.on_chord_input(chord(BINDING, mode, true), t0 + ms(3000)),
            Some(Effect::Stop { .. })
        ));
    }

    #[test]
    fn the_chord_that_stops_a_locked_session_does_not_start_another() {
        let mode = ShortcutActivation::Toggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        assert!(state
            .on_chord_input(chord(BINDING, mode, true), t0)
            .is_some());
        assert!(state
            .on_chord_input(chord(BINDING, mode, false), t0 + ms(100))
            .is_none());
        // Ctrl, Win, Shift pour arrêter : Win arrête, Shift rejoint le même appui.
        assert!(matches!(
            state.on_chord_input(chord(BINDING, mode, true), t0 + ms(4000)),
            Some(Effect::Stop { .. })
        ));
        assert!(state
            .on_chord_input(chord(CMD, mode, true), t0 + ms(4030))
            .is_none());
        assert!(state
            .on_chord_input(chord(CMD, mode, false), t0 + ms(4100))
            .is_none());
        assert!(state
            .on_chord_input(chord(BINDING, mode, false), t0 + ms(4120))
            .is_none());
        assert!(state.on_processing_finished().is_none());
        assert_eq!(state.stage, Stage::Idle);
    }

    #[test]
    fn shift_on_a_later_press_never_upgrades_an_older_recording() {
        let mode = ShortcutActivation::HoldOrToggle;
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        assert!(state
            .on_chord_input(chord(BINDING, mode, true), t0)
            .is_some());
        assert!(state
            .on_chord_input(chord(BINDING, mode, false), t0 + ms(100))
            .is_none());
        assert!(state.on_grace_expired().is_none());
        assert!(state.is_recording_locked());
        assert!(matches!(
            state.on_chord_input(chord(BINDING, mode, true), t0 + ms(5000)),
            Some(Effect::Stop { .. })
        ));
        assert!(state.on_command_added().is_none());
        assert!(!state.session_command);
    }

    #[test]
    fn external_triggers_bypass_the_chord_merge() {
        let mut state = CoordinatorState::new();
        let t0 = Instant::now();
        let external = |at| {
            InputEvent {
                external: true,
                mode: ShortcutActivation::Toggle,
                hold_threshold: Duration::ZERO,
                ..chord(BINDING, ShortcutActivation::Toggle, true)
            }
            .with_time(at)
        };
        assert!(matches!(
            state.on_chord_input(external(t0), t0),
            Some(Effect::Start { command: false, .. })
        ));
        assert!(matches!(
            state.on_chord_input(external(t0 + ms(10)), t0 + ms(10)),
            Some(Effect::Stop { .. })
        ));
    }

    impl InputEvent {
        fn with_time(self, received_at: Instant) -> Self {
            Self {
                received_at,
                ..self
            }
        }
    }
}
