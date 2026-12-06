//! La fenêtre à laquelle la dictée est destinée. Relâcher la touche Windows de
//! Ctrl+Win peut encore ouvrir le menu Démarrer quand le hook clavier répond trop
//! tard (Windows le saute alors) ; le collage atterrirait dans sa zone de recherche.
//! La fenêtre au premier plan au début de la dictée est mémorisée, et si une
//! fenêtre surgissante du shell tient le premier plan au moment du collage, elle est
//! fermée et cette fenêtre est ramenée devant.

use std::sync::atomic::{AtomicIsize, Ordering};

/// Fenêtre au premier plan au début de la dictée en cours (0 : aucune connue).
static START_WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Indique si `exe` (normalisé, tel que `voice::context::foreground_exe_name`
/// le renvoie) est une fenêtre surgissante du shell qu'une touche Windows parasite ouvre.
#[must_use]
pub fn is_shell_popup(exe: &str) -> bool {
    matches!(
        exe,
        "searchhost" | "startmenuexperiencehost" | "shellexperiencehost" | "searchapp"
    )
}

/// Mémorise la fenêtre au premier plan au début de la dictée.
pub fn note_dictation_start() {
    START_WINDOW.store(imp::foreground(), Ordering::Relaxed);
}

/// Avant un collage : ferme une fenêtre surgissante du shell qui a pris le premier
/// plan depuis le début de la dictée et ramène la fenêtre de la dictée. Renvoie
/// si elle l'a fait.
pub fn recover_from_shell_popup() -> bool {
    let start = START_WINDOW.load(Ordering::Relaxed);
    if start == 0 || imp::foreground() == start {
        return false;
    }
    let popup =
        crate::voice::context::foreground_exe_name().is_some_and(|exe| is_shell_popup(&exe));
    if !popup {
        return false;
    }
    let restored = imp::close_popup_and_restore(start);
    tracing::info!(
        restored,
        "menu du shell ouvert pendant la dictée : refermé avant le collage"
    );
    restored
}

#[cfg(windows)]
mod imp {
    use std::time::Duration;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VK_ESCAPE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, IsWindow, SetForegroundWindow,
    };

    pub fn foreground() -> isize {
        // SAFETY: aucun argument ; seule la valeur du handle est gardée.
        unsafe { GetForegroundWindow() }.0 as isize
    }

    fn key(flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    pub fn close_popup_and_restore(start: isize) -> bool {
        let window = HWND(start as *mut core::ffi::c_void);
        // SAFETY: `window` est seulement testé ; un handle périmé donne false.
        if !unsafe { IsWindow(Some(window)) }.as_bool() {
            return false;
        }
        let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
        let size = i32::try_from(std::mem::size_of::<INPUT>()).unwrap_or(i32::MAX);
        // SAFETY: `inputs` est un tableau valide d'entrées clavier de cette taille.
        unsafe { SendInput(&inputs, size) };
        std::thread::sleep(Duration::from_millis(120));
        // SAFETY: un handle de fenêtre vérifié plus haut ; l'entrée qui vient d'être
        // envoyée autorise ce processus à changer le premier plan.
        let _ = unsafe { SetForegroundWindow(window) };
        std::thread::sleep(Duration::from_millis(80));
        foreground() == start
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn foreground() -> isize {
        0
    }

    pub fn close_popup_and_restore(_start: isize) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::is_shell_popup;

    #[test]
    fn the_start_menu_and_search_count_as_shell_popups() {
        assert!(is_shell_popup("searchhost"));
        assert!(is_shell_popup("startmenuexperiencehost"));
        assert!(!is_shell_popup("explorer"));
        assert!(!is_shell_popup("brave"));
        assert!(!is_shell_popup("notepad"));
    }
}
