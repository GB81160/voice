//! Une espace avant le texte collé quand le curseur suit un mot, pour que deux
//! dictées à la suite ne se collent pas (« à 10 h.J'ai »). Le caractère
//! avant le curseur est lu avec UI Automation ; quand l'application ne le
//! dit pas, rien n'est ajouté. Le caractère n'est jamais journalisé.

use std::sync::mpsc;
use std::time::Duration;

/// Délai dont l'application dispose pour répondre avant que le collage continue tel quel.
const PROBE_WAIT: Duration = Duration::from_millis(150);

/// Indique si `text` a besoin d'une espace devant lui après `before`.
#[must_use]
pub fn needs_leading_space(before: Option<char>, text: &str) -> bool {
    let Some(before) = before else {
        return false;
    };
    let Some(first) = text.chars().next() else {
        return false;
    };
    if before.is_whitespace()
        || matches!(
            before,
            '(' | '['
                | '{'
                | '«'
                | '"'
                | '\''
                | '’'
                | '‘'
                | '“'
                | '/'
                | '-'
                | '\u{a0}'
                | '\u{202f}'
        )
    {
        return false;
    }
    first.is_alphanumeric() || matches!(first, '«' | '(' | '"' | '“' | '€' | '$' | '#' | '@')
}

/// Indique si l'app au premier plan est un navigateur Chromium dont la page reste opaque pour
/// UI Automation jusqu'à ce qu'un client d'assistance la demande via MSAA. Limité aux
/// navigateurs : les apps Electron comme VS Code passent en mode lecteur d'écran dès que
/// leur accessibilité est activée.
#[must_use]
pub fn wakes_web_accessibility(exe: &str) -> bool {
    matches!(
        exe,
        "chrome" | "brave" | "vivaldi" | "opera" | "chromium" | "thorium" | "arc" | "msedge"
    )
}

/// Indique si l'élément qui a le focus est le champ caché d'un éditeur de code (VS Code
/// et les autres éditeurs Monaco) : hors du mode lecteur d'écran, son texte n'est qu'un
/// avis (« L'éditeur n'est pas accessible… »), donc ce qu'il dit du
/// curseur est faux.
#[must_use]
pub fn is_hidden_editor_input(class: &str) -> bool {
    class
        .split_whitespace()
        .any(|c| c == "native-edit-context" || c == "inputarea")
}

/// Indique si l'éditeur au premier plan cache son curseur à UI Automation mais laisse
/// Voice lire le caractère qui le précède en le sélectionnant et en le copiant (voir
/// `selection::char_before_caret_by_copy`). Limité aux éditeurs où Maj+Gauche
/// et Ctrl+C signifient cela et rien d'autre : VS Code et ses dérivés, le Writer de
/// `LibreOffice`, et ONLYOFFICE sur un document texte (dans un tableur, ils déplaceraient
/// la sélection de cellules).
#[must_use]
pub fn reads_by_copy(exe: &str, title: &str) -> bool {
    match exe {
        "code" | "code - insiders" | "cursor" | "windsurf" | "vscodium" => true,
        "soffice" | "soffice.bin" | "swriter" => title.ends_with("LibreOffice Writer"),
        "editors" => {
            let title = title.to_lowercase();
            let document = title.split(" - onlyoffice").next().unwrap_or_default();
            let extension = document.rsplit_once('.').map_or("", |(_, ext)| ext.trim());
            matches!(
                extension,
                "docx" | "doc" | "docm" | "dotx" | "dot" | "odt" | "ott" | "fodt" | "rtf" | "txt"
            )
        }
        _ => false,
    }
}

/// `text`, avec une espace devant quand le champ qui a le focus en a besoin.
#[must_use]
pub fn with_leading_space(text: String, app: &tauri::AppHandle) -> String {
    if text.is_empty() {
        return text;
    }
    let (tx, rx) = mpsc::channel();
    // Un thread dédié : UI Automation veut COM dans son propre appartement, et une
    // application qui ne répond pas ne doit pas bloquer le collage.
    let spawned = std::thread::Builder::new()
        .name("voice-spacing".into())
        .spawn(move || {
            let _ = tx.send(char_before_caret());
        });
    if spawned.is_err() {
        return text;
    }
    // Quand l'application ne le dit pas, la fin du dernier collage de Voice sert de repère,
    // à condition que rien n'ait déplacé le curseur depuis.
    // Le hook clavier suit ce qui est tapé ensuite (lettres, chiffres,
    // ponctuation de la disposition active, Retour arrière) et abandonne sur un clic,
    // une flèche ou un raccourci.
    // Toujours inconnu (un clic, Début, Fin, une flèche) dans un éditeur qui cache
    // son curseur : le caractère est sélectionné puis copié.
    let before = match rx.recv_timeout(PROBE_WAIT).unwrap_or(Probe::Unknown) {
        Probe::Known(before) => before,
        Probe::Unknown => voice_keys::before_cursor(memory::foreground_window())
            .or_else(memory::char_after_last_paste)
            .or_else(|| {
                let exe = crate::voice::context::foreground_exe_name()?;
                reads_by_copy(&exe, &memory::foreground_title())
                    .then(|| crate::voice::selection::char_before_caret_by_copy(app))
                    .flatten()
            }),
    };
    if needs_leading_space(before, &text) {
        format!(" {text}")
    } else {
        text
    }
}

/// Ce que l'application qui a le focus dit du caractère avant le curseur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    /// L'application n'expose pas son curseur.
    Unknown,
    /// Le caractère avant le curseur, `None` au début du champ.
    Known(Option<char>),
}

#[cfg(windows)]
fn char_before_caret() -> Probe {
    windows_impl::char_before_caret()
}

#[cfg(not(windows))]
fn char_before_caret() -> Probe {
    Probe::Unknown
}

#[cfg(windows)]
mod windows_impl {
    use super::Probe;
    use std::ffi::c_void;
    use std::time::Duration;
    use windows::core::{Interface, BOOL};
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        AccessibleObjectFromWindow, CUIAutomation, IAccessible, IUIAutomation,
        IUIAutomationTextPattern, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start,
        TextUnit_Character, UIA_TextPatternId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetClassNameW, GetForegroundWindow, OBJID_CLIENT,
    };

    /// Classe de fenêtre d'une zone de page Chromium.
    const PAGE_CLASS: &str = "Chrome_RenderWidgetHostHWND";
    /// Fréquence et espacement des nouvelles lectures du champ qui a le focus une fois que le
    /// navigateur a été invité à activer l'accessibilité de sa page.
    const WAKE_TRIES: u32 = 3;
    const WAKE_PAUSE: Duration = Duration::from_millis(25);

    struct ComGuard;

    impl Drop for ComGuard {
        fn drop(&mut self) {
            // SAFETY: apparié avec le CoInitializeEx réussi plus bas, même thread.
            unsafe { CoUninitialize() };
        }
    }

    pub fn char_before_caret() -> Probe {
        // SAFETY: COM pour ce thread éphémère seulement, défait par `ComGuard`.
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if init.is_err() {
            return Probe::Unknown;
        }
        let _com = ComGuard;
        match read() {
            Ok(found) => found,
            Err(error) => {
                tracing::debug!(%error, "caractère avant le curseur illisible");
                Probe::Unknown
            }
        }
    }

    fn read() -> windows::core::Result<Probe> {
        // SAFETY: simples appels COM sur des interfaces possédées par cette fonction.
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let pattern = match focused_text(&automation) {
                Some(pattern) => pattern,
                None if wake_browser() => {
                    let mut found = None;
                    for _ in 0..WAKE_TRIES {
                        std::thread::sleep(WAKE_PAUSE);
                        found = focused_text(&automation);
                        if found.is_some() {
                            break;
                        }
                    }
                    let Some(pattern) = found else {
                        return Ok(Probe::Unknown);
                    };
                    pattern
                }
                None => return Ok(Probe::Unknown),
            };
            // Un élément sans aucun texte ne dit rien du curseur : le
            // champ caché d'un éditeur sur canvas (ONLYOFFICE) est toujours vide.
            // La mémoire du dernier collage tranche, et elle répond « pas
            // d'espace » pour un champ réellement vide.
            let empty = pattern
                .DocumentRange()
                .and_then(|range| range.GetText(1))
                .map_or(true, |t| t.is_empty());
            if empty {
                return Ok(Probe::Unknown);
            }
            let ranges = pattern.GetSelection()?;
            if ranges.Length()? < 1 {
                return Ok(Probe::Unknown);
            }
            let caret = ranges.GetElement(0)?.Clone()?;
            // Réduire sur le début de la sélection, puis reculer d'un caractère.
            caret.MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                &caret,
                TextPatternRangeEndpoint_Start,
            )?;
            let moved =
                caret.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)?;
            if moved == 0 {
                return Ok(Probe::Known(None));
            }
            let text = caret.GetText(4)?.to_string();
            Ok(Probe::Known(text.chars().last()))
        }
    }

    /// Le motif texte de l'élément qui a le focus, quand il en a un qui dit
    /// la vérité sur le texte autour du curseur.
    fn focused_text(automation: &IUIAutomation) -> Option<IUIAutomationTextPattern> {
        // SAFETY: simples appels COM sur des interfaces possédées par l'appelant ou renvoyées ici.
        unsafe {
            let element = automation.GetFocusedElement().ok()?;
            let class = element
                .CurrentClassName()
                .map_or_else(|_| String::new(), |c| c.to_string());
            if super::is_hidden_editor_input(&class) {
                return None;
            }
            element
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()
        }
    }

    /// Demande à la zone de page d'un navigateur Chromium au premier plan son objet MSAA,
    /// ce qui active l'accessibilité de la page. Renvoie si elle l'a demandé.
    fn wake_browser() -> bool {
        let Some(exe) = crate::voice::context::foreground_exe_name() else {
            return false;
        };
        if !super::wakes_web_accessibility(&exe) {
            return false;
        }
        // SAFETY: aucun argument ; un HWND nul est géré.
        let window = unsafe { GetForegroundWindow() };
        if window.is_invalid() {
            return false;
        }
        let mut pages: Vec<HWND> = Vec::new();
        // SAFETY: `pages` survit à l'énumération, qui tourne de façon synchrone et
        // ne transmet son adresse qu'à `collect_page`.
        unsafe {
            let _ = EnumChildWindows(
                Some(window),
                Some(collect_page),
                LPARAM(std::ptr::from_mut(&mut pages) as isize),
            );
        }
        let client = u32::from_ne_bytes(OBJID_CLIENT.0.to_ne_bytes());
        for page in &pages {
            let mut object: *mut c_void = std::ptr::null_mut();
            // SAFETY: `object` reçoit une référence possédée, libérée par le drop plus bas.
            let asked = unsafe {
                AccessibleObjectFromWindow(*page, client, &IAccessible::IID, &raw mut object)
            };
            if asked.is_ok() && !object.is_null() {
                // SAFETY: un pointeur IAccessible non nul dont nous possédons la référence.
                drop(unsafe { IAccessible::from_raw(object) });
            }
        }
        !pages.is_empty()
    }

    /// Collecte les fenêtres de page Chromium sous la fenêtre au premier plan.
    unsafe extern "system" fn collect_page(window: HWND, pages: LPARAM) -> BOOL {
        let mut class = [0u16; 64];
        // SAFETY: `class` est un tampon inscriptible de sa propre longueur.
        let len = unsafe { GetClassNameW(window, &mut class) };
        let name = class
            .get(..usize::try_from(len).unwrap_or(0))
            .unwrap_or_default();
        if String::from_utf16_lossy(name) == PAGE_CLASS {
            // SAFETY: `pages` est l'adresse du Vec que `wake_browser` a prêté
            // pour la durée de l'énumération.
            let pages = unsafe { &mut *(pages.0 as *mut Vec<HWND>) };
            pages.push(window);
        }
        BOOL(1)
    }
}

/// Délai avant le début de la dictée pendant lequel son raccourci a pu être pressé :
/// une entrée vue avant cela est l'utilisateur qui déplace le curseur.
const SHORTCUT_WINDOW_MS: i32 = 400;

/// Indique si le curseur est toujours là où le dernier collage de Voice l'a laissé, d'après le
/// tick de la première entrée vue après ce collage et le tick auquel cette
/// dictée a démarré (tous deux issus de `GetLastInputInfo`, qui reboucle).
#[must_use]
pub fn cursor_untouched(first_input: Option<u32>, start: u32) -> bool {
    first_input.is_none_or(|first| {
        let ahead = i32::from_ne_bytes(start.wrapping_sub(first).to_ne_bytes());
        ahead <= SHORTCUT_WINDOW_MS
    })
}

/// Ce que Voice retient de son dernier collage, pour les applications qui n'exposent
/// pas le curseur (VS Code et les autres apps Electron) : la fenêtre, le dernier
/// caractère et le moment où l'utilisateur a ensuite touché le clavier ou la souris. Le
/// texte lui-même n'est jamais gardé.
#[cfg(windows)]
pub mod memory {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::time::Duration;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    const NO_INPUT: u32 = 0;
    const WATCH_STEP: Duration = Duration::from_millis(30);
    /// Pas pendant lesquels une nouvelle entrée compte encore comme le collage lui-même : les
    /// frappes du collage direct sont encore en cours de livraison (via les
    /// hooks clavier de bas niveau) après le retour de `SendInput`.
    const SETTLE_STEPS: u32 = 10;
    /// Dix minutes sans aucune entrée : le collage est trop ancien pour s'y fier.
    const WATCH_STEPS: u32 = 20_000;

    struct LastPaste {
        window: isize,
        last: char,
        first_input: Arc<AtomicU32>,
        watching: Arc<AtomicBool>,
        start: Option<u32>,
    }

    static LAST: Mutex<Option<LastPaste>> = Mutex::new(None);

    fn slot() -> MutexGuard<'static, Option<LastPaste>> {
        LAST.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn last_input_tick() -> Option<u32> {
        let mut info = LASTINPUTINFO {
            cbSize: u32::try_from(std::mem::size_of::<LASTINPUTINFO>()).ok()?,
            dwTime: 0,
        };
        // SAFETY: `info` porte sa propre taille et survit à l'appel.
        unsafe { GetLastInputInfo(&raw mut info) }
            .as_bool()
            .then_some(info.dwTime)
    }

    fn foreground() -> isize {
        // SAFETY: aucun argument ; seule la valeur du handle est gardée, pour comparaison.
        unsafe { GetForegroundWindow() }.0 as isize
    }

    /// La fenêtre au premier plan, comme simple valeur pour comparaison.
    #[must_use]
    pub fn foreground_window() -> isize {
        foreground()
    }

    /// Le titre de la fenêtre au premier plan (vide quand elle n'en a pas).
    #[must_use]
    pub fn foreground_title() -> String {
        use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;
        let mut buffer = [0u16; 512];
        // SAFETY: aucun argument ; un HWND nul est géré par GetWindowTextW.
        let window = unsafe { GetForegroundWindow() };
        // SAFETY: `buffer` est un tampon inscriptible de sa propre longueur.
        let len = unsafe { GetWindowTextW(window, &mut buffer) };
        let len = usize::try_from(len).unwrap_or(0);
        String::from_utf16_lossy(buffer.get(..len).unwrap_or_default())
    }

    /// Mémorise un collage qui a laissé le curseur après `last`, et guette la
    /// prochaine entrée clavier ou souris.
    pub fn note_paste(last: Option<char>) {
        voice_keys::seed_cursor(last, foreground());
        let (Some(last), Some(mut base)) = (last, last_input_tick()) else {
            forget();
            return;
        };
        let first_input = Arc::new(AtomicU32::new(NO_INPUT));
        let watching = Arc::new(AtomicBool::new(true));
        let previous = slot().replace(LastPaste {
            window: foreground(),
            last,
            first_input: Arc::clone(&first_input),
            watching: Arc::clone(&watching),
            start: None,
        });
        if let Some(previous) = previous {
            previous.watching.store(false, Ordering::Relaxed);
        }
        let spawned = std::thread::Builder::new()
            .name("voice-input-watch".into())
            .spawn(move || {
                for step in 0..WATCH_STEPS {
                    std::thread::sleep(WATCH_STEP);
                    if !watching.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some(tick) = last_input_tick().filter(|tick| *tick != base) {
                        if step < SETTLE_STEPS {
                            base = tick;
                            continue;
                        }
                        first_input.store(tick.max(1), Ordering::Relaxed);
                        return;
                    }
                }
                let mut slot = slot();
                if slot
                    .as_ref()
                    .is_some_and(|paste| Arc::ptr_eq(&paste.watching, &watching))
                {
                    *slot = None;
                }
            });
        if spawned.is_err() {
            forget();
        }
    }

    /// Une dictée démarre : le tick de son raccourci. Un second démarrage sans
    /// collage entre les deux (une dictée annulée) efface la mémoire.
    pub fn note_dictation_start() {
        let mut slot = slot();
        let Some(paste) = slot.as_mut() else {
            return;
        };
        if paste.start.is_some() {
            paste.watching.store(false, Ordering::Relaxed);
            *slot = None;
            return;
        }
        paste.start = last_input_tick();
    }

    /// Le curseur a pu bouger d'une façon que Voice ne peut pas suivre (une touche qu'il a envoyée).
    pub fn forget() {
        voice_keys::forget_cursor();
        if let Some(paste) = slot().take() {
            paste.watching.store(false, Ordering::Relaxed);
        }
    }

    /// Le dernier caractère du dernier collage de Voice, quand la même fenêtre est au
    /// premier plan et que rien d'autre que le raccourci de dictée n'a été pressé depuis.
    pub fn char_after_last_paste() -> Option<char> {
        let window = foreground();
        let slot = slot();
        let Some(paste) = slot.as_ref() else {
            tracing::debug!("mémoire du collage : aucun collage retenu");
            return None;
        };
        if paste.window != window {
            tracing::debug!("mémoire du collage : autre fenêtre au premier plan");
            return None;
        }
        let start = paste.start?;
        let first = paste.first_input.load(Ordering::Relaxed);
        let first = (first != NO_INPUT).then_some(first);
        let untouched = super::cursor_untouched(first, start);
        tracing::debug!(
            untouched,
            ms_before_start = first.map(|f| start.wrapping_sub(f)),
            "mémoire du collage"
        );
        untouched.then_some(paste.last)
    }
}

/// Pas de mémoire de collage hors de Windows.
#[cfg(not(windows))]
pub mod memory {
    pub fn note_paste(_last: Option<char>) {}
    pub fn note_dictation_start() {}
    pub fn forget() {}
    #[must_use]
    pub fn foreground_window() -> isize {
        0
    }
    #[must_use]
    pub fn foreground_title() -> String {
        String::new()
    }
    #[must_use]
    pub fn char_after_last_paste() -> Option<char> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::needs_leading_space;

    #[test]
    fn only_text_editors_are_read_by_copy() {
        use super::reads_by_copy;
        assert!(reads_by_copy(
            "code",
            "notes.txt - Voice - Visual Studio Code"
        ));
        assert!(reads_by_copy("editors", "Document1.docx - ONLYOFFICE"));
        assert!(reads_by_copy("editors", "Lettre.odt - ONLYOFFICE"));
        assert!(reads_by_copy(
            "soffice.bin",
            "Sans nom 1 \u{2014} LibreOffice Writer"
        ));
        assert!(!reads_by_copy(
            "soffice.bin",
            "Sans nom 1 \u{2014} LibreOffice Calc"
        ));
        // Un tableur, une présentation ou la page d'accueil : les flèches déplacent les cellules.
        assert!(!reads_by_copy("editors", "Classeur1.xlsx - ONLYOFFICE"));
        assert!(!reads_by_copy("editors", "Présentation1.pptx - ONLYOFFICE"));
        assert!(!reads_by_copy("editors", "ONLYOFFICE"));
        // Les terminaux et le reste : Ctrl+C pourrait arrêter un programme.
        assert!(!reads_by_copy("windowsterminal", "PowerShell"));
        assert!(!reads_by_copy("brave", "Recette"));
    }

    #[test]
    fn the_cursor_counts_as_untouched_only_when_the_shortcut_came_first() {
        use super::cursor_untouched;
        // Rien de vu, ou seulement les touches du raccourci juste avant le démarrage.
        assert!(cursor_untouched(None, 10_000));
        assert!(cursor_untouched(Some(9_850), 10_000));
        // Le surveillant a vu le raccourci un peu après la lecture du démarrage.
        assert!(cursor_untouched(Some(10_030), 10_000));
        // Un clic ou une touche deux secondes avant le raccourci.
        assert!(!cursor_untouched(Some(8_000), 10_000));
        // À travers le rebouclage du compteur de ticks.
        assert!(cursor_untouched(Some(u32::MAX - 100), 50));
        assert!(!cursor_untouched(Some(u32::MAX - 5_000), 50));
    }

    #[test]
    fn a_dictation_after_a_word_or_a_full_stop_gets_a_space() {
        assert!(needs_leading_space(Some('.'), "J'ai mis à jour"));
        assert!(needs_leading_space(Some('e'), "merci"));
        assert!(needs_leading_space(Some(','), "et toi"));
        assert!(needs_leading_space(Some('h'), "« Voice »"));
    }

    #[test]
    fn no_space_at_the_start_after_a_space_or_an_opening_mark() {
        assert!(!needs_leading_space(None, "Bonjour"));
        assert!(!needs_leading_space(Some(' '), "Bonjour"));
        assert!(!needs_leading_space(Some('\n'), "Bonjour"));
        assert!(!needs_leading_space(Some('('), "voir"));
        assert!(!needs_leading_space(Some('\''), "est"));
        assert!(!needs_leading_space(Some('«'), "Voice"));
    }

    #[test]
    fn the_hidden_input_of_vs_code_is_not_trusted() {
        assert!(super::is_hidden_editor_input("native-edit-context"));
        assert!(super::is_hidden_editor_input(
            "inputarea monaco-mouse-cursor-text"
        ));
        assert!(!super::is_hidden_editor_input("RichEditD2DPT"));
        assert!(!super::is_hidden_editor_input(""));
    }

    #[test]
    fn only_chromium_browsers_get_their_page_accessibility_woken() {
        assert!(super::wakes_web_accessibility("brave"));
        assert!(super::wakes_web_accessibility("chrome"));
        assert!(!super::wakes_web_accessibility("code"));
        assert!(!super::wakes_web_accessibility("slack"));
        assert!(!super::wakes_web_accessibility("notepad"));
    }

    #[test]
    fn punctuation_that_follows_a_word_stays_glued() {
        assert!(!needs_leading_space(Some('t'), ", merci"));
        assert!(!needs_leading_space(Some('t'), ". Merci"));
        assert!(!needs_leading_space(Some('t'), ""));
    }
}
