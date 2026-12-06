use crate::input::{self, EnigoState};
use crate::settings::{get_settings, AppSettings, AutoSubmitKey, ClipboardHandling, PasteMethod};
use enigo::{Direction, Enigo, Key, Keyboard};
use log::info;
use std::process::Command;
use std::sync::{mpsc, Mutex, PoisonError};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;

/// Sérialise les collages : des collages simultanés restaureraient la transcription
/// l'un de l'autre comme presse-papiers de l'utilisateur. Pris uniquement par `paste`,
/// qui ne tourne jamais sur le thread principal.
static PASTE_LOCK: Mutex<()> = Mutex::new(());

/// Exécute `f` avec l'Enigo partagé sur le thread principal et attend le résultat. S'exécute directement si on est déjà sur le thread principal, donc sans interblocage.
fn with_enigo<T: Send + 'static>(
    app_handle: &AppHandle,
    f: impl FnOnce(&mut Enigo) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let app = app_handle.clone();
    app_handle
        .run_on_main_thread(move || {
            let result = (|| {
                let enigo_state = app
                    .try_state::<EnigoState>()
                    .ok_or("Enigo state not initialized")?;
                let mut enigo = enigo_state
                    .0
                    .lock()
                    .map_err(|e| format!("Failed to lock Enigo: {}", e))?;
                f(&mut enigo)
            })();
            let _ = tx.send(result);
        })
        .map_err(|e| format!("Failed to run input on the main thread: {}", e))?;
    // Une closure abandonnée (boucle d'événements en cours d'arrêt) ferme le canal.
    rx.recv()
        .map_err(|_| "Main thread dropped the input request".to_string())?
}

fn write_text_to_clipboard(app_handle: &AppHandle, text: &str) -> Result<(), String> {
    app_handle
        .clipboard()
        .write_text(text)
        .map_err(|e| format!("Failed to write to clipboard: {}", e))
}

/// Voice : [`write_text_to_clipboard`], réessayé tant qu'une autre application
/// tient le presse-papiers (`voice::clipboard_retry`).
fn write_text_with_retry(app_handle: &AppHandle, text: &str) -> Result<(), String> {
    use crate::voice::clipboard_retry::{always, retry, RetryPolicy};
    retry(
        RetryPolicy::PASTE,
        || write_text_to_clipboard(app_handle, text),
        always,
        std::thread::sleep,
    )
    .map_err(|e| e.to_string())
}

fn finish_clipboard_paste(
    paste_result: Result<(), String>,
    paste_delay_after_ms: u64,
    restore_clipboard: impl FnOnce(),
) -> Result<(), String> {
    std::thread::sleep(Duration::from_millis(paste_delay_after_ms));
    restore_clipboard();
    paste_result
}

/// Colle du texte via le presse-papiers : sauvegarde le contenu actuel, écrit le texte, envoie la touche de collage, restaure le presse-papiers.
fn paste_via_clipboard(
    text: &str,
    app_handle: &AppHandle,
    paste_method: &PasteMethod,
    paste_delay_ms: u64,
    paste_delay_after_ms: u64,
) -> Result<(), String> {
    let clipboard = app_handle.clipboard();
    // Voice : réessayé tant qu'une autre application tient le presse-papiers. S'il
    // reste pris, le contenu d'origine est inconnu : il n'est alors ni restauré ni
    // effacé plus bas.
    let (saved_text, original_unknown) = {
        use crate::voice::clipboard_retry::{is_busy, retry, RetryPolicy};
        match retry(
            RetryPolicy::PASTE,
            || clipboard.read_text().map_err(|e| e.to_string()),
            |e: &String| is_busy(e),
            std::thread::sleep,
        ) {
            Ok(text) => (Some(text).filter(|t| !t.is_empty()), false),
            Err(e) => (None, is_busy(&e.last)),
        }
    };
    // Ne cherche une image que s'il n'y a pas de texte à restaurer. Le texte est de
    // loin le cas courant, et lire une image décode tout le bitmap : le chemin du texte
    // reste donc exactement aussi léger qu'avant.
    let saved_image = if saved_text.is_none() && !original_unknown {
        clipboard.read_image().ok().map(|image| image.to_owned())
    } else {
        None
    };

    // Écrit d'abord le texte dans le presse-papiers
    if let Err(e) = write_text_with_retry(app_handle, text) {
        // Voice : le texte est dans l'historique ; le copier aussi dès que le
        // presse-papiers se libère, pour le coller à la main.
        crate::voice::clipboard_retry::copy_when_free(app_handle, text.to_string());
        return Err(e);
    }

    std::thread::sleep(Duration::from_millis(paste_delay_ms));

    // Capture les erreurs d'injection de touches pour restaurer le presse-papiers
    // d'origine avant de les transmettre à l'appelant.
    let paste_result = (|| -> Result<(), String> {
        // Envoie la combinaison de touches de collage
        let paste_method = *paste_method;
        with_enigo(app_handle, move |enigo| match paste_method {
            // L'ancien chemin ne peut pas détecter un accord mal synchronisé, il garde donc
            // le maintien prudent de 100 ms sur le modificateur.
            PasteMethod::CtrlV => input::send_paste_ctrl_v(enigo, 100),
            PasteMethod::CtrlShiftV => input::send_paste_ctrl_shift_v(enigo, 100),
            PasteMethod::ShiftInsert => input::send_paste_shift_insert(enigo, 100),
            _ => Err("Invalid paste method for clipboard paste".into()),
        })?;

        Ok(())
    })();

    finish_clipboard_paste(paste_result, paste_delay_after_ms, || {
        // Restaure le contenu d'origine du presse-papiers même si l'injection de touches a
        // échoué. Le texte passe en premier pour que ce chemin reste identique à l'ancien
        // comportement ; une image n'est restaurée que si le presse-papiers ne contenait
        // aucun texte, le cas qui effaçait auparavant les captures d'écran sans prévenir.
        if let Some(clipboard_content) = saved_text {
            if let Err(e) = write_text_with_retry(app_handle, &clipboard_content) {
                log::warn!("Could not restore the clipboard: {e}");
            }
        } else if let Some(image) = saved_image {
            info!("Restoring image to clipboard");
            let restored = crate::voice::clipboard_retry::retry(
                crate::voice::clipboard_retry::RetryPolicy::PASTE,
                || clipboard.write_image(&image).map_err(|e| e.to_string()),
                crate::voice::clipboard_retry::always,
                std::thread::sleep,
            );
            if let Err(e) = restored {
                log::warn!("Could not restore the clipboard image: {e}");
            }
        } else if original_unknown {
            // Voice : l'original n'a pas pu être lu ; l'effacer pourrait le détruire.
            log::warn!("Clipboard was held during the paste; leaving it as is");
        } else {
            // Il n'y avait rien au départ : ne pas laisser la transcription derrière soi.
            let _ = clipboard.clear();
        }
    })
}

/// Colle du texte en appelant un script externe.
/// Le script reçoit le texte à coller comme unique argument.
fn paste_via_external_script(text: &str, script_path: &str) -> Result<(), String> {
    info!("Pasting via external script: {}", script_path);

    // Ne capture pas les sorties du script : un processus enfant qui en
    // hériterait ferait attendre l'appel jusqu'à sa propre fin.
    use std::process::Stdio;
    let status = Command::new(script_path)
        .arg(text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to execute external script '{}': {}", script_path, e))?;

    if !status.success() {
        return Err(format!(
            "External script '{}' failed with exit code {:?}",
            script_path,
            status.code()
        ));
    }

    Ok(())
}

/// Saisit le texte directement en simulant des appuis de touches un par un.
fn paste_direct(text: &str, app_handle: &AppHandle) -> Result<(), String> {
    let text = text.to_string();
    with_enigo(app_handle, move |enigo| {
        input::paste_text_direct(enigo, &text)
    })
}

pub(crate) fn send_return_key(enigo: &mut Enigo, key_type: AutoSubmitKey) -> Result<(), String> {
    match key_type {
        AutoSubmitKey::Enter => {
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
        }
        AutoSubmitKey::CtrlEnter => {
            enigo
                .key(Key::Control, Direction::Press)
                .map_err(|e| format!("Failed to press Control key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
            enigo
                .key(Key::Control, Direction::Release)
                .map_err(|e| format!("Failed to release Control key: {}", e))?;
        }
        AutoSubmitKey::CmdEnter => {
            enigo
                .key(Key::Meta, Direction::Press)
                .map_err(|e| format!("Failed to press Meta/Cmd key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
            enigo
                .key(Key::Meta, Direction::Release)
                .map_err(|e| format!("Failed to release Meta/Cmd key: {}", e))?;
        }
    }

    Ok(())
}

fn should_send_auto_submit(auto_submit: bool, paste_method: PasteMethod) -> bool {
    auto_submit && paste_method != PasteMethod::None
}

/// Ce que [`paste`] a fait du texte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    Pasted,
    /// La fenêtre au premier plan ne reçoit aucune saisie de Voice, donc rien n'est arrivé.
    Blocked,
}

/// Indique si `paste_method` fonctionne en envoyant des frappes à la fenêtre au premier plan.
fn sends_keys(paste_method: PasteMethod) -> bool {
    match paste_method {
        PasteMethod::Direct
        | PasteMethod::CtrlV
        | PasteMethod::CtrlShiftV
        | PasteMethod::ShiftInsert => true,
        PasteMethod::None | PasteMethod::ExternalScript => false,
    }
}

/// Colle `text` dans l'app au premier plan. À appeler depuis un thread de travail, jamais
/// depuis le thread principal : elle dort entre les étapes (l'injection de saisie passe par `with_enigo`).
pub fn paste(text: String, app_handle: AppHandle) -> Result<PasteOutcome, String> {
    let _paste = PASTE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    // Voice : une copie tardive d'un collage précédent échoué ne doit pas écraser celui-ci.
    crate::voice::clipboard_retry::paste_started();
    let settings = get_settings(&app_handle);
    // Voice : un menu Démarrer égaré ne doit pas recevoir le texte.
    if sends_keys(settings.paste_method) {
        crate::voice::focus::recover_from_shell_popup();
    }

    // Windows écarte les frappes que Voice envoie à une fenêtre élevée, parfois sans
    // le signaler : on demande donc avant de coller au lieu de se fier au résultat. Le
    // collage a quand même lieu normalement ; seul ce que Voice rapporte change.
    let blocked =
        sends_keys(settings.paste_method) && crate::utils::foreground_window_is_elevated();
    // Voice : une espace devant quand le curseur suit un mot.
    let keys = sends_keys(settings.paste_method);
    let text = if keys {
        crate::voice::spacing::with_leading_space(text, &app_handle)
    } else {
        text
    };
    // Voice : où le curseur finit, pour l'espace de la dictée suivante.
    let left_after = if settings.append_trailing_space {
        Some(' ')
    } else {
        text.chars().last()
    };
    let remembered = keys && !blocked && !settings.auto_submit;
    let result = paste_as_configured(text, app_handle, settings);
    if remembered && result.is_ok() {
        crate::voice::spacing::memory::note_paste(left_after);
    } else {
        crate::voice::spacing::memory::forget();
    }
    if !blocked {
        return result.map(|()| PasteOutcome::Pasted);
    }
    if let Err(e) = result {
        log::warn!("Paste into an elevated window failed: {e}");
    }
    Ok(PasteOutcome::Blocked)
}

fn paste_as_configured(
    text: String,
    app_handle: AppHandle,
    settings: AppSettings,
) -> Result<(), String> {
    let paste_method = settings.paste_method;
    let paste_delay_ms = settings.paste_delay_ms;
    let paste_delay_after_ms = settings.paste_delay_after_ms;

    // Ajoute une espace finale si le réglage est actif
    let text = if settings.append_trailing_space {
        format!("{} ", text)
    } else {
        text
    };

    info!(
        "Using paste method: {:?}, delay before: {}ms, delay after: {}ms",
        paste_method, paste_delay_ms, paste_delay_after_ms
    );

    // Effectue le collage
    match paste_method {
        PasteMethod::None => {
            info!("PasteMethod::None selected - skipping paste action");
        }
        PasteMethod::Direct => {
            paste_direct(&text, &app_handle)?;
        }
        PasteMethod::CtrlV | PasteMethod::CtrlShiftV | PasteMethod::ShiftInsert => {
            // Collage séquencé par accusé de réception, derrière un réglage de débogage
            // (#502) : restaure le presse-papiers après que la cible a réellement lu la
            // transcription, pas sur minuterie. En cas de succès, il gère tout le collage
            // (y compris l'envoi automatique et le presse-papiers) de façon asynchrone ; en
            // cas d'échec, on retombe sur l'ancien chemin, inchangé.
            if settings.reliable_paste {
                // S'exécute entièrement sur le thread principal, comme il l'exige.
                let (text, app) = (text.clone(), app_handle.clone());
                let (auto_submit, auto_submit_key, clipboard_handling) = (
                    settings.auto_submit,
                    settings.auto_submit_key,
                    settings.clipboard_handling,
                );
                let reliable_result = with_enigo(&app_handle, move |enigo| {
                    crate::paste_tx::try_reliable_paste(
                        &text,
                        &app,
                        &paste_method,
                        enigo,
                        auto_submit,
                        auto_submit_key,
                        clipboard_handling,
                    )
                });
                match reliable_result {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        log::warn!("Reliable paste unavailable ({e}); falling back to legacy paste")
                    }
                }
            }
            paste_via_clipboard(
                &text,
                &app_handle,
                &paste_method,
                paste_delay_ms,
                paste_delay_after_ms,
            )?
        }
        PasteMethod::ExternalScript => {
            let script_path = settings
                .external_script_path
                .as_ref()
                .filter(|p| !p.is_empty())
                .ok_or("External script path is not configured")?;
            paste_via_external_script(&text, script_path)?;
        }
    }

    if should_send_auto_submit(settings.auto_submit, paste_method) {
        std::thread::sleep(Duration::from_millis(50));
        let auto_submit_key = settings.auto_submit_key;
        if let Err(error) = with_enigo(&app_handle, move |enigo| {
            send_return_key(enigo, auto_submit_key)
        }) {
            log::warn!("Paste succeeded, but auto-submit failed: {error}");
        }
    }

    // Après le collage, copie éventuellement dans le presse-papiers selon les réglages
    if settings.clipboard_handling == ClipboardHandling::CopyToClipboard {
        write_text_with_retry(&app_handle, &text)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn auto_submit_requires_setting_enabled() {
        assert!(!should_send_auto_submit(false, PasteMethod::CtrlV));
        assert!(!should_send_auto_submit(false, PasteMethod::Direct));
    }

    #[test]
    fn auto_submit_skips_none_paste_method() {
        assert!(!should_send_auto_submit(true, PasteMethod::None));
    }

    #[test]
    fn auto_submit_runs_for_active_paste_methods() {
        assert!(should_send_auto_submit(true, PasteMethod::CtrlV));
        assert!(should_send_auto_submit(true, PasteMethod::Direct));
        assert!(should_send_auto_submit(true, PasteMethod::CtrlShiftV));
        assert!(should_send_auto_submit(true, PasteMethod::ShiftInsert));
    }

    #[test]
    fn clipboard_is_restored_before_key_injection_error_is_returned() {
        let restored = Cell::new(false);
        let result = finish_clipboard_paste(Err("input failed".into()), 0, || {
            restored.set(true);
        });

        assert_eq!(result.unwrap_err(), "input failed");
        assert!(restored.get());
    }
}
