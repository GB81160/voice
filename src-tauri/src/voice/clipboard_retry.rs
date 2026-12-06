//! Nouvelles tentatives autour du presse-papiers de Windows.
//!
//! Une autre application (un gestionnaire de presse-papiers, un client de bureau
//! à distance, une app Office) peut garder le presse-papiers ouvert quelques millisecondes ; `arboard`
//! échoue alors aussitôt avec « held by another party ». Le collage retente ses
//! lectures et écritures avec une attente croissante (environ 10 essais sur 450 ms),
//! et si le presse-papiers est toujours pris, copie le texte dès qu'il se libère,
//! pendant quelques secondes, pour que l'utilisateur puisse le coller à la main.
//!
//! La boucle de tentatives reçoit son opération et son attente en paramètres : elle
//! se teste donc sans presse-papiers. Le texte du presse-papiers n'est jamais journalisé.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::AppHandle;

/// Combien de fois et combien de temps essayer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Nombre total d'essais, le premier compris (au moins 1).
    pub attempts: u32,
    /// Attente après le premier échec ; la n-ième attente vaut `n × step`.
    pub step: Duration,
}

impl RetryPolicy {
    /// Chemin du collage : 10 essais, attentes de 10, 20, … 90 ms (450 ms en tout).
    pub const PASTE: Self = Self {
        attempts: 10,
        step: Duration::from_millis(10),
    };

    /// Copie tardive après un collage raté : un essai toutes les 250 ms environ pendant
    /// à peu près 15 s (60 essais, attente constante).
    pub const LATE_COPY_ATTEMPTS: u32 = 60;
    pub const LATE_COPY_WAIT: Duration = Duration::from_millis(250);

    /// Attente avant l'essai `next` (compté à partir de 1, donc `next ≥ 2`).
    #[must_use]
    pub fn wait_before(self, next: u32) -> Duration {
        self.step * next.saturating_sub(1)
    }

    /// La somme de toutes les attentes, quand tous les essais échouent.
    #[cfg(test)]
    #[must_use]
    pub fn total_wait(self) -> Duration {
        (2..=self.attempts).map(|n| self.wait_before(n)).sum()
    }
}

/// Tous les essais ont échoué.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{last} (après {attempts} tentative(s))")]
pub struct RetryError<E: std::fmt::Display> {
    /// La dernière erreur.
    pub last: E,
    /// Essais effectués.
    pub attempts: u32,
}

/// Exécute `op` jusqu'à ce qu'il réussisse, qu'une erreur ne vaille pas un nouvel
/// essai (`retryable` à false) ou que `policy.attempts` soit atteint, en appelant `sleep`
/// avec une attente croissante entre les essais.
///
/// # Errors
/// La dernière erreur, avec le nombre d'essais effectués.
pub fn retry<T, E: std::fmt::Display>(
    policy: RetryPolicy,
    mut op: impl FnMut() -> Result<T, E>,
    retryable: impl Fn(&E) -> bool,
    mut sleep: impl FnMut(Duration),
) -> Result<T, RetryError<E>> {
    let attempts = policy.attempts.max(1);
    let mut attempt = 1;
    loop {
        match op() {
            Ok(value) => {
                if attempt > 1 {
                    tracing::debug!(attempt, "presse-papiers obtenu après réessai");
                }
                return Ok(value);
            }
            Err(last) if attempt >= attempts || !retryable(&last) => {
                return Err(RetryError {
                    last,
                    attempts: attempt,
                });
            }
            Err(_) => {
                attempt += 1;
                sleep(policy.wait_before(attempt));
            }
        }
    }
}

/// Indique si une erreur du presse-papiers signale qu'une autre application le tient
/// (`ClipboardOccupied` d'arboard), le seul échec qu'un nouvel essai peut corriger.
/// « Empty » ou « not in this format » sont des réponses, pas des échecs.
#[must_use]
pub fn is_busy(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("held by another party")
        || message.contains("clipboard is not accessible")
        || message.contains("clipboardoccupied")
}

/// Toute erreur du presse-papiers vaut un nouvel essai en écriture : le texte doit
/// y arriver.
#[must_use]
pub fn always<E>(_: &E) -> bool {
    true
}

/// Incrémenté à chaque collage, pour qu'une copie tardive s'arrête quand un collage
/// plus récent commence (sinon elle écraserait le texte plus récent).
static PASTE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Marque le début d'un collage ; annule toute copie tardive encore en attente.
pub fn paste_started() {
    PASTE_GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// Le collage n'a pas pu écrire dans le presse-papiers : continue d'essayer en arrière-plan
/// pendant environ 15 s, pour que le texte puisse être collé à la main une fois libéré.
/// Le texte reste uniquement en mémoire.
pub fn copy_when_free(app: &AppHandle, text: String) {
    let generation = PASTE_GENERATION.load(Ordering::SeqCst);
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("clipboard-late-copy".into())
        .spawn(move || {
            use tauri_plugin_clipboard_manager::ClipboardExt;
            let policy = RetryPolicy {
                attempts: RetryPolicy::LATE_COPY_ATTEMPTS,
                step: Duration::ZERO,
            };
            let current = || PASTE_GENERATION.load(Ordering::SeqCst) == generation;
            let result = retry(
                policy,
                || {
                    if !current() {
                        return Err(LateCopy::Superseded);
                    }
                    app.clipboard()
                        .write_text(text.clone())
                        .map_err(|e| LateCopy::Clipboard(e.to_string()))
                },
                |e| matches!(e, LateCopy::Clipboard(_)),
                |_| std::thread::sleep(RetryPolicy::LATE_COPY_WAIT),
            );
            match result {
                Ok(()) => {
                    tracing::info!("texte copié dans le presse-papiers après un collage raté");
                }
                Err(error) => tracing::warn!(%error, "presse-papiers resté indisponible"),
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "copie différée impossible");
    }
}

/// Pourquoi la copie tardive s'est arrêtée.
#[derive(Debug, thiserror::Error)]
enum LateCopy {
    #[error("presse-papiers indisponible : {0}")]
    Clipboard(String),
    #[error("une dictée plus récente a pris le relais")]
    Superseded,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const BUSY: &str = "The native clipboard is not accessible due to being held by another party.";

    #[test]
    fn the_paste_policy_tries_ten_times_in_about_half_a_second() {
        let policy = RetryPolicy::PASTE;
        assert_eq!(policy.attempts, 10);
        assert_eq!(policy.wait_before(2), Duration::from_millis(10));
        assert_eq!(policy.wait_before(10), Duration::from_millis(90));
        assert_eq!(policy.total_wait(), Duration::from_millis(450));
    }

    #[test]
    fn success_at_once_never_sleeps() {
        let slept = Cell::new(0);
        let result: Result<u8, RetryError<String>> = retry(
            RetryPolicy::PASTE,
            || Ok(7),
            |_| true,
            |_| slept.set(slept.get() + 1),
        );
        assert_eq!(result, Ok(7));
        assert_eq!(slept.get(), 0);
    }

    #[test]
    fn a_busy_clipboard_is_retried_with_growing_waits_until_it_frees_up() {
        let calls = Cell::new(0);
        let waits = RefCell::new(Vec::new());
        let result = retry(
            RetryPolicy::PASTE,
            || {
                calls.set(calls.get() + 1);
                if calls.get() < 4 {
                    Err(BUSY.to_owned())
                } else {
                    Ok("ok")
                }
            },
            |e: &String| is_busy(e),
            |d| waits.borrow_mut().push(d),
        );
        assert_eq!(result, Ok("ok"));
        assert_eq!(calls.get(), 4);
        assert_eq!(
            *waits.borrow(),
            vec![
                Duration::from_millis(10),
                Duration::from_millis(20),
                Duration::from_millis(30)
            ]
        );
    }

    #[test]
    fn gives_up_after_the_last_attempt_with_the_last_error() {
        let calls = Cell::new(0);
        let total = Cell::new(Duration::ZERO);
        let result: Result<(), _> = retry(
            RetryPolicy::PASTE,
            || {
                calls.set(calls.get() + 1);
                Err(format!("busy {}", calls.get()))
            },
            always,
            |d| total.set(total.get() + d),
        );
        let error = result.unwrap_err();
        assert_eq!(error.attempts, 10);
        assert_eq!(error.last, "busy 10");
        assert_eq!(calls.get(), 10);
        assert_eq!(total.get(), RetryPolicy::PASTE.total_wait());
    }

    #[test]
    fn an_answer_that_is_not_busy_is_not_retried() {
        let calls = Cell::new(0);
        let result: Result<(), _> = retry(
            RetryPolicy::PASTE,
            || {
                calls.set(calls.get() + 1);
                Err("The clipboard contents were not available in the requested format or the clipboard is empty.".to_owned())
            },
            |e: &String| is_busy(e),
            |_| panic!("no wait for a final answer"),
        );
        assert_eq!(result.unwrap_err().attempts, 1);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn a_zero_attempt_policy_still_tries_once() {
        let calls = Cell::new(0);
        let policy = RetryPolicy {
            attempts: 0,
            step: Duration::from_millis(5),
        };
        let _ = retry(
            policy,
            || {
                calls.set(calls.get() + 1);
                Err::<(), _>("x".to_owned())
            },
            always,
            |_| {},
        );
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn recognises_arboards_busy_message_only() {
        assert!(is_busy(BUSY));
        assert!(is_busy(&format!("Failed to write to clipboard: {BUSY}")));
        assert!(!is_busy(
            "The clipboard contents were not available in the requested format or the clipboard is empty."
        ));
        assert!(!is_busy("Unknown error"));
    }

    #[test]
    fn the_error_message_is_french() {
        let error = RetryError {
            last: "occupé".to_owned(),
            attempts: 3,
        };
        assert_eq!(error.to_string(), "occupé (après 3 tentative(s))");
    }
}
