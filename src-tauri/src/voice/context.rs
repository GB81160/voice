//! L'app dans laquelle l'utilisateur dicte, identifiée par le nom de son exécutable,
//! pour choisir le style d'écriture (voir `voice::store::style`).

/// Nom de l'exécutable du processus de la fenêtre au premier plan : nom de fichier seul,
/// en minuscules, sans `.exe` (`outlook`, `slack`, `winword`). `None` quand
/// il n'y a pas de fenêtre au premier plan ou que son processus ne peut pas être
/// interrogé (par exemple une app élevée alors que Voice tourne sans élévation).
#[cfg(windows)]
#[must_use]
pub fn foreground_exe_name() -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    /// Ferme le handle du processus quelle que soit la façon dont la fonction se termine.
    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: le handle vient d'un OpenProcess réussi et il est
            // fermé exactement une fois, ici.
            if let Err(e) = unsafe { CloseHandle(self.0) } {
                tracing::debug!(target: "voice::context", erreur = %e, "CloseHandle a échoué");
            }
        }
    }

    // SAFETY: aucun argument ; un HWND nul (aucune fenêtre au premier plan) est géré.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `hwnd` est un handle de fenêtre (peut-être périmé, ce que l'appel
    // tolère) et `pid` survit à l'appel.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
    if pid == 0 {
        return None;
    }
    // SAFETY: appel simple ; un échec est renvoyé comme erreur.
    let process = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => OwnedHandle(handle),
        Err(e) => {
            tracing::debug!(target: "voice::context", erreur = %e, "processus au premier plan inaccessible");
            return None;
        }
    };
    let mut buffer = [0u16; 1024];
    let mut len = u32::try_from(buffer.len()).ok()?;
    // SAFETY: `buffer` contient `len` unités UTF-16 et survit à l'appel, qui
    // écrit au plus `len` unités et range la longueur écrite dans `len`.
    let queried = unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut len,
        )
    };
    if let Err(e) = queried {
        tracing::debug!(target: "voice::context", erreur = %e, "chemin du processus illisible");
        return None;
    }
    let path = String::from_utf16_lossy(buffer.get(..usize::try_from(len).ok()?)?);
    let name = crate::voice::store::style::normalize_exe(&path);
    (!name.is_empty()).then_some(name)
}

/// Aucune détection de l'app au premier plan hors de Windows.
#[cfg(not(windows))]
#[must_use]
pub fn foreground_exe_name() -> Option<String> {
    None
}

#[cfg(all(test, windows))]
// `assert!(x.is_empty())` se lit mieux qu'une comparaison avec un tableau vide.
#[allow(clippy::assert_is_empty)]
mod tests {
    use super::*;

    #[test]
    fn foreground_name_is_normalized_when_present() {
        // Un lanceur de tests peut n'avoir aucune fenêtre au premier plan ; seule la
        // forme d'un nom trouvé est vérifiée.
        if let Some(name) = foreground_exe_name() {
            assert!(!name.is_empty());
            assert_eq!(name, name.to_lowercase());
            assert!(std::path::Path::new(&name)
                .extension()
                .is_none_or(|e| !e.eq_ignore_ascii_case("exe")));
            assert!(!name.contains('\\'));
        }
    }
}
