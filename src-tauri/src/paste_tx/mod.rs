//! Collage par presse-papiers séquencé par accusé de réception (« collage fiable »,
//! derrière un réglage de débogage).
//!
//! L'ancien collage par presse-papiers (`clipboard::paste_via_clipboard`) restaure
//! le presse-papiers précédent après un délai fixe. À ce moment, la frappe de
//! collage est seulement *mise en file* : l'application cible lit le presse-papiers
//! quand sa boucle d'événements y arrive, donc tout délai fixe peut perdre la course
//! et l'utilisateur voit son ancien presse-papiers collé à la place (#502).
//!
//! Ce module publie plutôt la transcription comme une *promesse paresseuse* et
//! attend que le système d'exploitation nous signale qu'un consommateur a vraiment
//! lu le presse-papiers (un « accusé de réception ») avant de restaurer :
//!
//! Windows : rendu différé (`SetClipboardData(CF_UNICODETEXT, NULL)`), la fenêtre
//! propriétaire reçoit `WM_RENDERFORMAT` à la lecture.
//!
//! Deux règles rendent l'accusé de réception fiable :
//!
//! 1. Seuls comptent les accusés observés *après* l'injection de l'accord de
//!    collage. Une lecture antérieure vient d'un tiers trop zélé (gestionnaire de
//!    presse-papiers, antivirus) qui réagit au changement du presse-papiers lui-même.
//! 2. La restauration n'a lieu que si on possède encore le presse-papiers (numéro
//!    de séquence inchangé, aucun événement de perte de propriété). Si l'utilisateur
//!    a copié autre chose entre-temps, son action l'emporte.
//!
//! La restauration attend en plus une courte période de calme après le *dernier*
//! accusé, car certaines applications lisent le presse-papiers plusieurs fois par
//! collage (Chromium sonde, puis lit). Un délai maximal borne la durée pendant
//! laquelle la transcription peut occuper le presse-papiers ; le mode d'échec est
//! toujours « la transcription reste un peu plus longtemps dans le presse-papiers »,
//! jamais « un contenu périmé est collé ».

use std::time::{Duration, Instant};

mod windows;

use windows as platform;

/// Durée pendant laquelle la transcription reste dans le presse-papiers après la
/// *dernière* lecture observée, avant la restauration. Couvre les applications qui
/// lisent le presse-papiers plusieurs fois par collage (par exemple Chromium, qui
/// sonde puis lit).
pub(crate) const QUIET_PERIOD: Duration = Duration::from_millis(200);

/// Durée maximale pendant laquelle la transcription peut occuper le presse-papiers
/// avant qu'on restaure quels que soient les accusés. Assez longue pour qu'une cible
/// raisonnablement chargée puisse toujours lire d'abord ; assez courte pour qu'une
/// frappe perdue ne laisse pas la transcription longtemps dans le presse-papiers.
pub(crate) const RESTORE_TIMEOUT: Duration = Duration::from_secs(8);

/// Quand l'accord n'a pas pu être injecté du tout, aucun accusé légitime ne peut
/// arriver : on restaure donc vite au lieu d'attendre tout le délai maximal.
pub(crate) const FAILED_INJECTION_TIMEOUT: Duration = Duration::from_millis(500);

/// Trace partagée, entre threads, d'une transaction de collage.
#[derive(Debug)]
pub(crate) struct TxState {
    /// Moment où la transcription a été publiée dans le presse-papiers.
    pub published_at: Instant,
    /// Moment où l'accord de collage a été injecté. Seuls les accusés *postérieurs*
    /// prouvent que la cible a lu la transcription : les lectures antérieures viennent
    /// de tiers trop zélés qui réagissent au changement du presse-papiers lui-même.
    pub injected_at: Option<Instant>,
    /// L'accord n'a pas pu être envoyé ; on écourte l'attente.
    pub injection_failed: bool,
    /// Moments où un consommateur a demandé les données du presse-papiers.
    pub receipts: Vec<Instant>,
    /// Quelqu'un d'autre a pris la propriété du presse-papiers (l'utilisateur a copié ailleurs, ...).
    pub ownership_lost: bool,
    /// Une transaction de collage plus récente a réglé celle-ci plus tôt (voir la
    /// logique de vidage dans le module de la plateforme).
    pub cancelled: bool,
    /// L'Entrée après collage (envoi automatique) a été envoyée pour cette transaction.
    pub auto_submit_sent: bool,
    /// Le premier accusé postérieur à l'injection a été journalisé.
    pub logged_receipt: bool,
}

impl TxState {
    pub fn new() -> Self {
        Self {
            published_at: Instant::now(),
            injected_at: None,
            injection_failed: false,
            receipts: Vec::new(),
            ownership_lost: false,
            cancelled: false,
            auto_submit_sent: false,
            logged_receipt: false,
        }
    }

    /// Enregistre un accusé de lecture, en journalisant le premier qui compte comme preuve.
    pub fn record_receipt(&mut self, at: Instant) {
        self.receipts.push(at);
        if !self.logged_receipt {
            if let Some(injected) = self.injected_at {
                if at >= injected {
                    self.logged_receipt = true;
                    log::info!(
                        "[reliable-paste] clipboard read {}ms after chord",
                        at.duration_since(injected).as_millis()
                    );
                }
            }
        }
    }

    pub fn last_receipt_after_injection(&self) -> Option<Instant> {
        let injected = self.injected_at?;
        self.receipts.iter().copied().rev().find(|t| *t >= injected)
    }

    pub fn any_receipt_after_injection(&self) -> bool {
        self.last_receipt_after_injection().is_some()
    }
}

pub(crate) enum WaitDecision {
    KeepWaiting,
    /// Arrête d'attendre ; règle la transaction (envoi automatique + restauration protégée).
    Finish,
}

/// Décision pure : selon l'état actuel de la transaction, continuer d'attendre la
/// lecture de la cible, ou terminer maintenant. Les deux boucles d'événements de
/// plateforme l'appellent.
pub(crate) fn evaluate(state: &TxState, now: Instant) -> WaitDecision {
    if state.ownership_lost || state.cancelled {
        return WaitDecision::Finish;
    }
    if let Some(last) = state.last_receipt_after_injection() {
        if now.duration_since(last) >= QUIET_PERIOD {
            return WaitDecision::Finish;
        }
    }
    let deadline = if state.injection_failed {
        FAILED_INJECTION_TIMEOUT
    } else {
        RESTORE_TIMEOUT
    };
    if now.duration_since(state.published_at) >= deadline {
        return WaitDecision::Finish;
    }
    WaitDecision::KeepWaiting
}

/// Maintien du modificateur pour l'accord séquencé par accusé, gardé identique à
/// l'ancien chemin (100 ms) pour la bêta : ce maintien a été ajouté dans #165 car les
/// systèmes de vrais utilisateurs perdaient les accords relâchés trop vite, et la
/// bêta doit valider le mécanisme d'accusé sans changer une seconde variable.
///
/// Une fois les accusés éprouvés sur le terrain, ce réglage pourra être ajusté sans
/// risque : un accord que la cible ne reconnaît jamais ne produit aucun accusé et
/// est journalisé (« no read within timeout ») au lieu d'échouer en silence. Un
/// maintien plus court (mesuré fonctionnel à 10 ms sur une machine rapide, ce qui
/// fait passer la latence visible d'environ 110 ms à environ 20 ms) pourra donc
/// être essayé plus tard comme une expérience à part.
const CHORD_HOLD_MS: u64 = 100;

/// Envoie l'accord de collage de la plateforme pour la méthode configurée.
pub(crate) fn send_chord(
    enigo: &mut enigo::Enigo,
    paste_method: &crate::settings::PasteMethod,
) -> Result<(), String> {
    use crate::settings::PasteMethod;
    match paste_method {
        PasteMethod::CtrlV => crate::input::send_paste_ctrl_v(enigo, CHORD_HOLD_MS),
        PasteMethod::CtrlShiftV => crate::input::send_paste_ctrl_shift_v(enigo, CHORD_HOLD_MS),
        PasteMethod::ShiftInsert => crate::input::send_paste_shift_insert(enigo, CHORD_HOLD_MS),
        other => Err(format!(
            "Invalid paste method for clipboard paste: {:?}",
            other
        )),
    }
}

/// Tente le collage séquencé par accusé. Renvoie `Err` avant toute publication quand
/// la transaction de la plateforme ne peut pas démarrer ; l'appelant doit alors se
/// rabattre sur l'ancien chemin de collage. Sur `Ok`, la publication et l'injection
/// de l'accord sont terminées, et la restauration protégée (plus l'envoi
/// automatique) se termine de façon asynchrone.
pub(crate) fn try_reliable_paste(
    text: &str,
    app_handle: &tauri::AppHandle,
    paste_method: &crate::settings::PasteMethod,
    enigo: &mut enigo::Enigo,
    auto_submit: bool,
    auto_submit_key: crate::settings::AutoSubmitKey,
    clipboard_handling: crate::settings::ClipboardHandling,
) -> Result<(), String> {
    platform::run(
        text,
        app_handle,
        paste_method,
        enigo,
        auto_submit,
        auto_submit_key,
        clipboard_handling,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_after_publish(published_ago: Duration) -> TxState {
        let mut s = TxState::new();
        s.published_at = Instant::now() - published_ago;
        s
    }

    #[test]
    fn keeps_waiting_without_receipt_within_timeout() {
        let s = state_after_publish(Duration::from_millis(100));
        assert!(matches!(
            evaluate(&s, Instant::now()),
            WaitDecision::KeepWaiting
        ));
    }

    #[test]
    fn finishes_after_quiet_period_once_read() {
        let mut s = state_after_publish(Duration::from_millis(300));
        s.injected_at = Some(Instant::now() - Duration::from_millis(250));
        s.receipts.push(Instant::now() - QUIET_PERIOD);
        assert!(matches!(evaluate(&s, Instant::now()), WaitDecision::Finish));
    }

    #[test]
    fn waits_through_quiet_period_after_recent_read() {
        let mut s = state_after_publish(Duration::from_millis(300));
        s.injected_at = Some(Instant::now() - Duration::from_millis(100));
        s.receipts.push(Instant::now() - Duration::from_millis(50));
        assert!(matches!(
            evaluate(&s, Instant::now()),
            WaitDecision::KeepWaiting
        ));
    }

    #[test]
    fn pre_injection_receipt_does_not_count() {
        let mut s = state_after_publish(Duration::from_millis(300));
        s.receipts.push(Instant::now() - Duration::from_millis(200));
        s.injected_at = Some(Instant::now() - Duration::from_millis(100));
        assert!(!s.any_receipt_after_injection());
        assert!(matches!(
            evaluate(&s, Instant::now()),
            WaitDecision::KeepWaiting
        ));
    }

    #[test]
    fn finishes_on_timeout_without_receipt() {
        let s = state_after_publish(RESTORE_TIMEOUT);
        assert!(matches!(evaluate(&s, Instant::now()), WaitDecision::Finish));
    }

    #[test]
    fn failed_injection_uses_short_timeout() {
        let mut s = state_after_publish(FAILED_INJECTION_TIMEOUT);
        s.injection_failed = true;
        assert!(matches!(evaluate(&s, Instant::now()), WaitDecision::Finish));
    }

    #[test]
    fn ownership_loss_finishes_immediately() {
        let mut s = state_after_publish(Duration::from_millis(10));
        s.ownership_lost = true;
        assert!(matches!(evaluate(&s, Instant::now()), WaitDecision::Finish));
    }
}
