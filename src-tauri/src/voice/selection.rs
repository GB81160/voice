//! Lit le texte sélectionné dans l'application active, pour le mode commande.
//!
//! UI Automation d'abord (le `TextPattern` de l'élément qui a le focus), qui ne demande
//! aucune frappe et laisse le presse-papiers tranquille. Quand l'élément n'a pas de
//! motif texte, un Ctrl+C simulé, avec le presse-papiers sauvegardé puis restauré
//! autour. Le texte n'est jamais journalisé, seulement sa longueur.

use std::sync::mpsc;
use std::time::Duration;
use tauri::AppHandle;

/// Comment la sélection a été lue, pour le diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionSource {
    UiAutomation,
    Clipboard,
}

/// Ce que la lecture de la sélection a trouvé.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Le texte sélectionné et sa provenance.
    Text(String, SelectionSource),
    /// L'application indique que rien n'est sélectionné : générer au curseur.
    Empty,
}

impl Selection {
    /// Le texte sélectionné, s'il y en a un.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text, _) => Some(text),
            Self::Empty => None,
        }
    }
}

/// Ce que la sonde UI Automation a trouvé.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiaProbe {
    /// L'élément qui a le focus expose un motif texte : sa sélection (peut-être
    /// vide) et l'indication que l'élément entier ne contient aucun texte.
    Selection { text: String, document_empty: bool },
    /// Aucun élément avec le focus ou aucun motif texte : il faut essayer le presse-papiers.
    Unsupported,
}

/// Tranche entre la réponse UIA et le repli sur le presse-papiers.
///
/// Une sélection vide dans un élément qui ne contient aucun texte n'est pas
/// fiable : les éditeurs dessinés sur un canvas (ONLYOFFICE) donnent le focus à un champ
/// de saisie caché alors que le texte sélectionné vit ailleurs. Le presse-papiers est alors essayé ;
/// sans vraie sélection, il ne change pas, et la réponse reste
/// `Empty`. Un élément avec du texte (y compris l'avis de VS Code) garde sa réponse
/// vide, pour qu'aucun Ctrl+C n'y copie une ligne entière.
#[must_use]
pub fn from_uia(probe: UiaProbe) -> Option<Selection> {
    match probe {
        UiaProbe::Selection {
            text,
            document_empty,
        } if text.trim().is_empty() => (!document_empty).then_some(Selection::Empty),
        UiaProbe::Selection { text, .. } => {
            Some(Selection::Text(text, SelectionSource::UiAutomation))
        }
        UiaProbe::Unsupported => None,
    }
}

/// Le résultat du repli Ctrl+C : le texte copié seulement si le presse-papiers a changé.
#[must_use]
pub fn from_clipboard(changed: bool, copied: Option<String>) -> Selection {
    match copied {
        Some(text) if changed && !text.trim().is_empty() => {
            Selection::Text(text, SelectionSource::Clipboard)
        }
        _ => Selection::Empty,
    }
}

/// Une sélection lue en arrière-plan pendant que l'utilisateur parle.
pub struct PendingSelection(mpsc::Receiver<Selection>);

impl PendingSelection {
    /// Commence à lire la sélection sur un thread de travail.
    #[must_use]
    pub fn start(app: &AppHandle) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let app = app.clone();
        let spawned = std::thread::Builder::new()
            .name("selection".into())
            .spawn(move || {
                let _ = tx.send(read_selection(&app));
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "lecture de la sélection impossible");
        }
        Self(rx)
    }

    /// La sélection, en attendant au plus `timeout`. Une lecture qui ne s'est pas terminée
    /// compte comme une absence de sélection.
    #[must_use]
    pub fn wait(self, timeout: Duration) -> Selection {
        self.0.recv_timeout(timeout).unwrap_or(Selection::Empty)
    }
}

/// Lit la sélection de l'application au premier plan (bloquant).
#[must_use]
pub fn read_selection(app: &AppHandle) -> Selection {
    #[cfg(windows)]
    {
        if let Some(selection) = from_uia(windows_impl::probe_uia()) {
            log_selection(&selection);
            return selection;
        }
        let selection = windows_impl::copy_selection(app);
        log_selection(&selection);
        selection
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        Selection::Empty
    }
}

/// Ce qu'un Maj+Gauche suivi de Ctrl+C dit du caractère avant le curseur,
/// et si une sélection a été faite (et doit être réduite de nouveau).
///
/// - rien de copié : rien à sélectionner, le curseur est au début du
///   document (ONLYOFFICE ne copie rien sans sélection) ;
/// - une copie que VS Code marque comme faite depuis une sélection vide : Maj+Gauche
///   n'a rien sélectionné, le curseur est au début du document, même quand
///   la ligne copiée est vide (un saut de ligne seul) ;
/// - un saut de ligne, ou un caractère : c'est ce qui précède le curseur ;
/// - plusieurs caractères finissant par un saut de ligne : VS Code a copié toute la
///   ligne parce que rien n'était sélectionné, donc le curseur est au début ;
/// - tout le reste : son dernier caractère (un accent écrit avec deux points
///   de code, un emoji avec son sélecteur de variante).
///
/// `None` représente le début du document et une copie qui ne dit
/// rien d'exploitable : les deux signifient pas d'espace.
#[must_use]
pub fn before_from_copy(
    changed: bool,
    copied: Option<&str>,
    empty_selection: bool,
) -> (Option<char>, bool) {
    if !changed || empty_selection {
        return (None, false);
    }
    let Some(text) = copied else {
        return (None, true);
    };
    if matches!(text, "\r\n" | "\n" | "\r") {
        return (Some('\n'), true);
    }
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (None, _) => (None, true),
        (Some(c), None) => (Some(c), true),
        _ if text.ends_with('\n') => (None, false),
        _ => (text.chars().last(), true),
    }
}

/// Indique si les données personnalisées qu'un éditeur basé sur Chromium a mises à côté d'une copie (le
/// format de presse-papiers « Chromium Web Custom MIME Data Format », chaînes UTF-16)
/// portent la marque de VS Code pour une copie faite depuis une sélection vide, qui
/// copie toute la ligne.
#[must_use]
pub fn marks_empty_selection(custom_data: &[u8]) -> bool {
    let needle: Vec<u8> = "\"isFromEmptySelection\":true"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    custom_data.windows(needle.len()).any(|part| part == needle)
}

/// Le caractère avant le curseur d'un éditeur qui le cache à UI
/// Automation (ONLYOFFICE, VS Code), lu en le sélectionnant (Maj+Gauche) et
/// en le copiant, avec le presse-papiers restauré et la sélection réduite de nouveau
/// sur le curseur. `None` quand il est inconnu ou au début du document. Le
/// caractère n'est jamais journalisé.
#[must_use]
pub fn char_before_caret_by_copy(app: &AppHandle) -> Option<char> {
    #[cfg(windows)]
    {
        let started = std::time::Instant::now();
        let (changed, copied, empty_selection) = windows_impl::copy_char_before_caret(app);
        let (before, selected) = before_from_copy(changed, copied.as_deref(), empty_selection);
        if selected {
            if let Err(error) = windows_impl::press_right(app) {
                tracing::warn!(%error, "sélection du caractère non refermée");
            }
        }
        tracing::debug!(
            changed,
            empty_selection,
            selected,
            known = before.is_some(),
            ms = started.elapsed().as_millis(),
            "caractère avant le curseur lu par copie"
        );
        before
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        None
    }
}

#[cfg(windows)]
fn log_selection(selection: &Selection) {
    match selection {
        Selection::Text(text, source) => {
            tracing::debug!(?source, chars = text.chars().count(), "sélection lue");
        }
        Selection::Empty => tracing::debug!("aucune sélection"),
    }
}

/// Appuie sur Entrée dans l'application qui a le focus (« appuie sur Entrée »).
///
/// # Errors
/// Quand le simulateur de clavier n'est pas prêt ou refuse la touche.
pub fn press_enter(app: &AppHandle) -> Result<(), String> {
    use enigo::{Direction, Key, Keyboard};
    use tauri::Manager;
    // Après Entrée, le curseur est sur une nouvelle ligne, ou le champ a été envoyé et vidé.
    crate::voice::spacing::memory::forget();
    let state = app
        .try_state::<crate::input::EnigoState>()
        .ok_or("simulateur de clavier non initialisé")?;
    let mut enigo = state
        .0
        .lock()
        .map_err(|_| "simulateur de clavier indisponible".to_owned())?;
    enigo
        .key(Key::Return, Direction::Click)
        .map_err(|e| format!("touche Entrée refusée : {e}"))
}

#[cfg(windows)]
mod windows_impl {
    use super::{from_clipboard, Selection, UiaProbe};
    use std::time::{Duration, Instant};
    use tauri::AppHandle;
    use tauri_plugin_clipboard_manager::ClipboardExt;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationTextPattern, UIA_TextPatternId,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };

    /// Durée pendant laquelle l'utilisateur peut garder les touches du raccourci enfoncées (l'appui
    /// maintenu les garde pendant toute l'instruction) avant Ctrl+C.
    const KEY_RELEASE_WAIT: Duration = Duration::from_mins(5);
    /// Délai dont l'application dispose pour remplir le presse-papiers.
    const COPY_WAIT: Duration = Duration::from_millis(400);
    /// Au moment du collage, le raccourci est déjà relâché ; une touche encore tenue
    /// après ce délai appartient à l'utilisateur, et aucune touche n'est envoyée par-dessus.
    const CARET_RELEASE_WAIT: Duration = Duration::from_millis(500);
    /// ONLYOFFICE ne copie rien au début d'un document : l'attente d'un
    /// presse-papiers qui ne change pas doit rester courte, elle retarde le collage.
    const CARET_COPY_WAIT: Duration = Duration::from_millis(250);
    const POLL: Duration = Duration::from_millis(15);

    /// Désinitialise COM sur le thread qui l'a initialisé.
    struct ComGuard;

    impl Drop for ComGuard {
        fn drop(&mut self) {
            // SAFETY: apparié avec un CoInitializeEx réussi sur ce même
            // thread (`probe_uia`, `forget_in_history`).
            unsafe { CoUninitialize() };
        }
    }

    pub fn probe_uia() -> UiaProbe {
        // SAFETY: initialise COM pour ce thread de travail seulement ; défait par
        // `ComGuard` avant que le thread se termine.
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if init.is_err() {
            tracing::debug!(code = init.0, "COM indisponible pour UI Automation");
            return UiaProbe::Unsupported;
        }
        let _com = ComGuard;
        match selected_text() {
            Ok(Some((text, document_empty))) => UiaProbe::Selection {
                text,
                document_empty,
            },
            Ok(None) => UiaProbe::Unsupported,
            Err(error) => {
                tracing::debug!(%error, "UI Automation ne donne pas la sélection");
                UiaProbe::Unsupported
            }
        }
    }

    /// La sélection et l'indication que l'élément ne contient aucun texte ; `Ok(None)` quand
    /// l'élément qui a le focus n'a pas de motif texte.
    fn selected_text() -> windows::core::Result<Option<(String, bool)>> {
        // SAFETY: simples appels COM sur des interfaces possédées par cette fonction ; COM
        // est initialisé sur ce thread (voir `probe_uia`).
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let element = automation.GetFocusedElement()?;
            let class = element
                .CurrentClassName()
                .map_or_else(|_| String::new(), |c| c.to_string());
            let Ok(pattern) =
                element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            else {
                tracing::debug!(%class, "sélection : pas de motif texte");
                return Ok(None);
            };
            let ranges = pattern.GetSelection()?;
            let mut text = String::new();
            for i in 0..ranges.Length()? {
                let range = ranges.GetElement(i)?;
                text.push_str(&range.GetText(-1)?.to_string());
            }
            // Un caractère suffit pour reconnaître un élément vide.
            let document_empty = text.is_empty()
                && pattern
                    .DocumentRange()
                    .and_then(|range| range.GetText(1))
                    .map_or(true, |t| t.is_empty());
            tracing::debug!(
                %class,
                chars = text.chars().count(),
                document_empty,
                "sélection : motif texte"
            );
            Ok(Some((text, document_empty)))
        }
    }

    fn is_down(key: i32) -> bool {
        // SAFETY: GetAsyncKeyState ne fait que lire l'état de la touche.
        let state = unsafe { GetAsyncKeyState(key) };
        // Le bit de poids fort (signe) signifie « enfoncée maintenant ».
        state < 0
    }

    fn modifiers_down() -> bool {
        [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
            .iter()
            .any(|key| is_down(i32::from(key.0)))
    }

    fn sequence() -> u32 {
        // SAFETY: lit un compteur, aucune propriété en jeu.
        unsafe { GetClipboardSequenceNumber() }
    }

    /// Ctrl+C avec le presse-papiers sauvegardé puis restauré autour.
    /// VS Code copie toute la ligne quand rien n'est sélectionné, et marque cette
    /// copie : il n'y a alors pas de sélection.
    pub fn copy_selection(app: &AppHandle) -> Selection {
        let (changed, copied, empty_selection) = copy(app, false, KEY_RELEASE_WAIT, COPY_WAIT);
        from_clipboard(changed && !empty_selection, copied)
    }

    /// Maj+Gauche puis Ctrl+C, avec le presse-papiers sauvegardé puis restauré : le
    /// caractère avant le curseur d'un éditeur qui le cache. Indique si le
    /// presse-papiers a changé, ce qu'il contenait alors, et si VS Code a marqué la
    /// copie comme faite depuis une sélection vide. L'appelant réduit la
    /// sélection (voir `press_right`).
    pub fn copy_char_before_caret(app: &AppHandle) -> (bool, Option<String>, bool) {
        copy(app, true, CARET_RELEASE_WAIT, CARET_COPY_WAIT)
    }

    /// Appuie sur la flèche droite : réduit une sélection sur sa fin.
    ///
    /// # Errors
    /// Quand le simulateur de clavier n'est pas prêt ou refuse la touche.
    pub fn press_right(app: &AppHandle) -> Result<(), String> {
        use enigo::{Direction, Key, Keyboard};
        with_enigo(app, |enigo| {
            enigo
                .key(Key::RightArrow, Direction::Click)
                .map_err(|e| e.to_string())
        })
    }

    fn copy(
        app: &AppHandle,
        select_back: bool,
        release_wait: Duration,
        copy_wait: Duration,
    ) -> (bool, Option<String>, bool) {
        // Un Ctrl+C envoyé pendant que Win ou Shift est encore tenu serait un autre
        // raccourci : attendre que l'utilisateur relâche la combinaison.
        let waited = Instant::now();
        while modifiers_down() {
            if waited.elapsed() > release_wait {
                tracing::debug!("touches toujours enfoncées : pas de copie simulée");
                return (false, None, false);
            }
            std::thread::sleep(POLL);
        }

        let clipboard = app.clipboard();
        let saved = clipboard.read_text().ok();
        let since = history_now();
        let before = sequence();
        let sent = if select_back {
            send_shift_left(app).and_then(|()| send_ctrl_c(app))
        } else {
            send_ctrl_c(app)
        };
        if let Err(error) = sent {
            tracing::warn!(%error, "copie simulée impossible");
            return (false, None, false);
        }
        let started = Instant::now();
        while sequence() == before && started.elapsed() < copy_wait {
            std::thread::sleep(POLL);
        }
        let changed = sequence() != before;
        tracing::debug!(
            keys_wait_ms = waited.elapsed().as_millis() - started.elapsed().as_millis(),
            copy_wait_ms = started.elapsed().as_millis(),
            changed,
            "copie simulée"
        );
        let copied = if changed {
            clipboard.read_text().ok()
        } else {
            None
        };
        let empty_selection = changed && copied_from_empty_selection();
        if changed {
            if let Err(error) = restore(saved) {
                tracing::warn!(%error, "presse-papiers non restauré");
            }
            if let Some(text) = copied.clone().filter(|text| !text.is_empty()) {
                forget_in_history(text, since);
            }
        }
        (changed, copied, empty_selection)
    }

    /// Remet le texte de l'utilisateur, tenu à l'écart de l'historique du presse-papiers et du
    /// presse-papiers cloud : il y est déjà depuis que l'utilisateur l'a copié.
    fn restore(saved: Option<String>) -> Result<(), arboard::Error> {
        use arboard::SetExtWindows;
        let mut board = arboard::Clipboard::new()?;
        match saved {
            Some(text) if !text.is_empty() => board
                .set()
                .exclude_from_history()
                .exclude_from_cloud()
                .text(text),
            _ => board.clear(),
        }
    }

    /// Maintenant, comme l'historique du presse-papiers date ses éléments (en 100 ns depuis 1601).
    fn history_now() -> i64 {
        const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
        let since_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let ticks = i64::try_from(since_unix.as_nanos() / 100).unwrap_or(i64::MAX / 2);
        UNIX_EPOCH_TICKS + ticks
    }

    /// La copie que l'éditeur fait pour Voice arrive dans l'historique du presse-papiers quand
    /// l'utilisateur l'a activé (Win+V) : l'y retirer, en arrière-plan pour que
    /// le collage n'attende pas. Seuls les éléments datés à partir de la copie et
    /// contenant exactement le texte copié sont retirés.
    fn forget_in_history(copied: String, since: i64) {
        use windows::ApplicationModel::DataTransfer::{Clipboard, StandardDataFormats};
        // Pas de l'horloge entre deux lectures de l'heure système.
        const MARGIN: i64 = 500_000;
        let forget = move || -> windows::core::Result<u32> {
            if !Clipboard::IsHistoryEnabled()? {
                return Ok(0);
            }
            let text_format = StandardDataFormats::Text()?;
            let mut removed = 0;
            // L'historique est rempli de façon asynchrone : regarder de nouveau un moment.
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(100));
                let items = Clipboard::GetHistoryItemsAsync()?.get()?.Items()?;
                for item in &items {
                    if item.Timestamp()?.UniversalTime < since - MARGIN {
                        continue;
                    }
                    let content = item.Content()?;
                    if content.Contains(&text_format)?
                        && content.GetTextAsync()?.get()? == copied.as_str()
                        && Clipboard::DeleteItemFromHistory(&item)?
                    {
                        removed += 1;
                    }
                }
                if removed > 0 {
                    break;
                }
            }
            Ok(removed)
        };
        let spawned = std::thread::Builder::new()
            .name("clipboard-history".into())
            .spawn(move || {
                // Le presse-papiers WinRT est monothread : depuis un thread MTA, son
                // premier appel échoue avec 0x8000001D.
                // SAFETY: initialisé une fois sur ce nouveau thread, défait par
                // `ComGuard` avant que le thread se termine.
                let init = unsafe {
                    CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED)
                };
                if init.is_err() {
                    tracing::debug!(code = init.0, "COM indisponible pour l'historique");
                    return;
                }
                let _com = ComGuard;
                match forget() {
                    Ok(removed) => tracing::debug!(removed, "historique du presse-papiers"),
                    Err(error) => {
                        tracing::debug!(%error, "historique du presse-papiers inaccessible");
                    }
                }
            });
        if let Err(error) = spawned {
            tracing::debug!(%error, "historique du presse-papiers non nettoyé");
        }
    }

    /// Indique si VS Code a marqué la copie présente dans le presse-papiers comme faite depuis une
    /// sélection vide (il copie alors toute la ligne).
    fn copied_from_empty_selection() -> bool {
        use windows::core::w;
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::DataExchange::{
            CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            RegisterClipboardFormatW,
        };
        use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

        // SAFETY: enregistrer un nom de format ne fait que renvoyer son identifiant.
        let format =
            unsafe { RegisterClipboardFormatW(w!("Chromium Web Custom MIME Data Format")) };
        // SAFETY: lit si un format est présent, aucune propriété en jeu.
        if format == 0 || unsafe { IsClipboardFormatAvailable(format) }.is_err() {
            return false;
        }
        // L'éditeur peut encore tenir le presse-papiers un moment.
        let mut opened = false;
        for _ in 0..10 {
            // SAFETY: ouvert sans fenêtre propriétaire, fermé plus bas.
            if unsafe { OpenClipboard(None) }.is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !opened {
            return false;
        }
        // SAFETY: le handle appartient au presse-papiers, qui reste ouvert pendant que
        // la mémoire est verrouillée, lue, puis déverrouillée ; la tranche ne
        // survit pas au verrou.
        let marked = unsafe {
            GetClipboardData(format).is_ok_and(|handle| {
                let global = HGLOBAL(handle.0);
                let data = GlobalLock(global);
                if data.is_null() {
                    return false;
                }
                let bytes = std::slice::from_raw_parts(data.cast::<u8>(), GlobalSize(global));
                let marked = super::marks_empty_selection(bytes);
                let _ = GlobalUnlock(global);
                marked
            })
        };
        // SAFETY: ferme le presse-papiers ouvert plus haut.
        let _ = unsafe { CloseClipboard() };
        marked
    }

    fn with_enigo(
        app: &AppHandle,
        keys: impl FnOnce(&mut enigo::Enigo) -> Result<(), String>,
    ) -> Result<(), String> {
        use tauri::Manager;
        let state = app
            .try_state::<crate::input::EnigoState>()
            .ok_or("simulateur de clavier non initialisé")?;
        let mut enigo = state
            .0
            .lock()
            .map_err(|_| "simulateur de clavier indisponible".to_owned())?;
        keys(&mut enigo)
    }

    fn send_ctrl_c(app: &AppHandle) -> Result<(), String> {
        use enigo::{Direction, Key, Keyboard};
        with_enigo(app, |enigo| {
            enigo
                .key(Key::Control, Direction::Press)
                .map_err(|e| e.to_string())?;
            // VK_C, indépendant de la disposition du clavier.
            let clicked = enigo.key(Key::Other(0x43), Direction::Click);
            let released = enigo.key(Key::Control, Direction::Release);
            clicked.map_err(|e| e.to_string())?;
            released.map_err(|e| e.to_string())
        })
    }

    fn send_shift_left(app: &AppHandle) -> Result<(), String> {
        use enigo::{Direction, Key, Keyboard};
        with_enigo(app, |enigo| {
            enigo
                .key(Key::Shift, Direction::Press)
                .map_err(|e| e.to_string())?;
            let clicked = enigo.key(Key::LeftArrow, Direction::Click);
            let released = enigo.key(Key::Shift, Direction::Release);
            clicked.map_err(|e| e.to_string())?;
            released.map_err(|e| e.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uia_selection_is_used_as_is() {
        assert_eq!(
            from_uia(UiaProbe::Selection {
                text: "Tu viens ?".into(),
                document_empty: false
            }),
            Some(Selection::Text(
                "Tu viens ?".into(),
                SelectionSource::UiAutomation
            ))
        );
    }

    #[test]
    fn an_empty_uia_selection_means_generate_at_the_cursor() {
        assert_eq!(
            from_uia(UiaProbe::Selection {
                text: " \n".into(),
                document_empty: false
            }),
            Some(Selection::Empty)
        );
    }

    #[test]
    fn an_empty_hidden_input_falls_back_to_the_clipboard() {
        // ONLYOFFICE : le champ qui a le focus est vide, la sélection est sur le canvas.
        assert_eq!(
            from_uia(UiaProbe::Selection {
                text: String::new(),
                document_empty: true
            }),
            None
        );
    }

    #[test]
    fn no_text_pattern_falls_back_to_the_clipboard() {
        assert_eq!(from_uia(UiaProbe::Unsupported), None);
    }

    #[test]
    fn a_copied_character_tells_what_precedes_the_cursor() {
        // ONLYOFFICE au début d'un document : rien de sélectionné, rien de copié.
        assert_eq!(before_from_copy(false, None, false), (None, false));
        assert_eq!(before_from_copy(true, Some("("), false), (Some('('), true));
        assert_eq!(before_from_copy(true, Some("a"), false), (Some('a'), true));
        assert_eq!(
            before_from_copy(true, Some("\r\n"), false),
            (Some('\n'), true)
        );
        // VS Code au début d'un document copie toute la ligne.
        assert_eq!(
            before_from_copy(true, Some("Bonjour Marc.\r\n"), false),
            (None, false)
        );
        // ... et quand cette première ligne est vide, seule sa marque la distingue
        // d'un saut de ligne sélectionné : pas d'espace, et pas de flèche qui descendrait.
        assert_eq!(before_from_copy(true, Some("\r\n"), true), (None, false));
        // « é » écrit e + accent combinant.
        assert_eq!(
            before_from_copy(true, Some("e\u{301}"), false),
            (Some('\u{301}'), true)
        );
        assert_eq!(before_from_copy(true, Some(""), false), (None, true));
        assert_eq!(before_from_copy(true, None, false), (None, true));
    }

    #[test]
    fn vs_code_marks_a_copy_from_an_empty_selection() {
        let utf16 =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let mut pickle = vec![0x40, 0, 0, 0, 1, 0, 0, 0];
        pickle.extend(utf16("vscode-editor-data"));
        pickle.extend([0, 0]);
        pickle.extend(utf16(
            r#"{"version":1,"isFromEmptySelection":true,"multicursorText":null,"mode":"plaintext"}"#,
        ));
        assert!(marks_empty_selection(&pickle));
        // Décalage impair : la marque est trouvée quel que soit l'alignement.
        let mut shifted = vec![0];
        shifted.extend(&pickle);
        assert!(marks_empty_selection(&shifted));
        assert!(!marks_empty_selection(&utf16(
            r#"{"version":1,"isFromEmptySelection":false,"multicursorText":null}"#
        )));
        assert!(!marks_empty_selection(&[]));
    }

    #[test]
    fn the_copy_counts_only_if_the_clipboard_changed() {
        assert_eq!(
            from_clipboard(true, Some("abc".into())),
            Selection::Text("abc".into(), SelectionSource::Clipboard)
        );
        // Presse-papiers inchangé : ce qu'il contient est plus ancien que la copie.
        assert_eq!(from_clipboard(false, Some("abc".into())), Selection::Empty);
        assert_eq!(from_clipboard(true, Some("  ".into())), Selection::Empty);
        assert_eq!(from_clipboard(true, None), Selection::Empty);
        assert_eq!(Selection::Empty.text(), None);
    }
}
