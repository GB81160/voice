use enigo::{Enigo, Key, Keyboard, Mouse, Settings};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

/// Enveloppe d'Enigo à stocker dans l'état géré par Tauri.
/// Enigo est placé dans un Mutex car il exige un accès mutable.
pub struct EnigoState(pub Mutex<Enigo>);

impl EnigoState {
    pub fn new() -> Result<Self, String> {
        let enigo = Enigo::new(&Settings::default()).map_err(|e| {
            format!("Voice ne peut pas simuler le clavier pour coller le texte : {e}")
        })?;
        Ok(Self(Mutex::new(enigo)))
    }
}

/// Récupère la position actuelle du curseur de la souris avec l'instance Enigo gérée.
/// Renvoie None si l'état n'est pas disponible ou si la lecture de la position échoue.
pub fn get_cursor_position(app_handle: &AppHandle) -> Option<(i32, i32)> {
    let enigo_state = app_handle.try_state::<EnigoState>()?;
    let enigo = enigo_state.0.lock().ok()?;
    enigo.location().ok()
}

/// Envoie une commande de collage Ctrl+V avec le code de touche virtuelle.
/// Le collage fonctionne ainsi quelle que soit la disposition du clavier (par exemple russe, AZERTY, DVORAK).
///
/// `hold_ms` est la durée pendant laquelle le modificateur reste enfoncé après le clic
/// sur V, avant d'être relâché. La plupart des applications lisent le modificateur
/// dans les drapeaux de l'événement V et n'ont besoin d'aucun maintien, mais celles
/// qui interrogent l'état global du clavier en traitant la touche ont besoin que le
/// modificateur soit encore enfoncé : le maintien les couvre. Les appelants capables
/// de détecter un accord raté (par exemple le chemin de collage séquencé par accusé
/// de réception) peuvent utiliser un maintien bien plus court.
pub fn send_paste_ctrl_v(enigo: &mut Enigo, hold_ms: u64) -> Result<(), String> {
    let (modifier_key, v_key_code) = (Key::Control, Key::Other(0x56)); // VK_V

    // Appuie sur le modificateur + V
    enigo
        .key(modifier_key, enigo::Direction::Press)
        .map_err(|e| format!("Failed to press modifier key: {}", e))?;
    enigo
        .key(v_key_code, enigo::Direction::Click)
        .map_err(|e| format!("Failed to click V key: {}", e))?;

    std::thread::sleep(std::time::Duration::from_millis(hold_ms));

    enigo
        .key(modifier_key, enigo::Direction::Release)
        .map_err(|e| format!("Failed to release modifier key: {}", e))?;

    Ok(())
}

/// Envoie une commande de collage Ctrl+Shift+V.
/// Colle sans mise en forme dans les applications qui l'acceptent (terminaux).
pub fn send_paste_ctrl_shift_v(enigo: &mut Enigo, hold_ms: u64) -> Result<(), String> {
    let (modifier_key, v_key_code) = (Key::Control, Key::Other(0x56)); // VK_V

    // Appuie sur Ctrl + Shift + V
    enigo
        .key(modifier_key, enigo::Direction::Press)
        .map_err(|e| format!("Failed to press modifier key: {}", e))?;
    enigo
        .key(Key::Shift, enigo::Direction::Press)
        .map_err(|e| format!("Failed to press Shift key: {}", e))?;
    enigo
        .key(v_key_code, enigo::Direction::Click)
        .map_err(|e| format!("Failed to click V key: {}", e))?;

    std::thread::sleep(std::time::Duration::from_millis(hold_ms));

    enigo
        .key(Key::Shift, enigo::Direction::Release)
        .map_err(|e| format!("Failed to release Shift key: {}", e))?;
    enigo
        .key(modifier_key, enigo::Direction::Release)
        .map_err(|e| format!("Failed to release modifier key: {}", e))?;

    Ok(())
}

/// Envoie une commande de collage Shift+Insert.
/// Plus universel pour les terminaux et les logiciels anciens.
pub fn send_paste_shift_insert(enigo: &mut Enigo, hold_ms: u64) -> Result<(), String> {
    let insert_key_code = Key::Other(0x2D); // VK_INSERT

    // Appuie sur Shift + Insert
    enigo
        .key(Key::Shift, enigo::Direction::Press)
        .map_err(|e| format!("Failed to press Shift key: {}", e))?;
    enigo
        .key(insert_key_code, enigo::Direction::Click)
        .map_err(|e| format!("Failed to click Insert key: {}", e))?;

    std::thread::sleep(std::time::Duration::from_millis(hold_ms));

    enigo
        .key(Key::Shift, enigo::Direction::Release)
        .map_err(|e| format!("Failed to release Shift key: {}", e))?;

    Ok(())
}

/// Colle le texte directement avec la méthode texte d'enigo.
/// Utilise si possible les méthodes de saisie du système, sinon simule les frappes une par une.
pub fn paste_text_direct(enigo: &mut Enigo, text: &str) -> Result<(), String> {
    // Voice : enigo saisit un saut de ligne comme Entrée, ce qui envoie le message
    // dans une zone de discussion (Claude, Slack, Teams…) après la première ligne
    // d'une liste. Shift+Entrée y fait un saut de ligne, et en fait toujours un dans
    // les éditeurs. Un traitement de texte n'envoie rien sur Entrée et fait de
    // Shift+Entrée un saut de ligne simple à l'intérieur d'un paragraphe : là,
    // Entrée commence un vrai paragraphe.
    let paragraphs = crate::voice::context::foreground_exe_name().is_some_and(|exe| {
        breaks_paragraphs(&exe, &crate::voice::spacing::memory::foreground_title())
    });
    for (i, line) in direct_lines(text).into_iter().enumerate() {
        if i > 0 {
            use enigo::Direction::{Click, Press, Release};
            let sent = if paragraphs {
                enigo.key(Key::Return, Click)
            } else {
                enigo
                    .key(Key::Shift, Press)
                    .and_then(|()| enigo.key(Key::Return, Click))
                    .and_then(|()| enigo.key(Key::Shift, Release))
            };
            sent.map_err(|e| format!("Failed to send a line break: {e}"))?;
        }
        if !line.is_empty() {
            enigo
                .text(line)
                .map_err(|e| format!("Failed to send text directly: {e}"))?;
        }
    }
    Ok(())
}

/// Indique si l'app au premier plan est un traitement de texte, où Entrée commence
/// un paragraphe et n'envoie rien : Word, WordPad, LibreOffice Writer, et
/// ONLYOFFICE sur un document texte.
fn breaks_paragraphs(exe: &str, title: &str) -> bool {
    match exe {
        "winword" | "wordpad" => true,
        "soffice" | "soffice.bin" | "swriter" => title.ends_with("LibreOffice Writer"),
        "editors" => crate::voice::spacing::reads_by_copy(exe, title),
        _ => false,
    }
}

/// Les lignes de `text` telles qu'elles sont saisies une à une, fins de ligne
/// (`\n` ou `\r\n`) retirées.
fn direct_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

#[cfg(test)]
mod direct_tests {
    use super::{breaks_paragraphs, direct_lines};

    #[test]
    fn word_processors_get_real_paragraphs() {
        assert!(breaks_paragraphs("winword", "Document1 - Word"));
        assert!(breaks_paragraphs("editors", "Document1.docx - ONLYOFFICE"));
        assert!(breaks_paragraphs(
            "soffice.bin",
            "Sans nom 1 - LibreOffice Writer"
        ));
        // Les zones de discussion, navigateurs et éditeurs de code gardent Shift+Entrée.
        assert!(!breaks_paragraphs("slack", "Slack"));
        assert!(!breaks_paragraphs("brave", "Claude"));
        assert!(!breaks_paragraphs("code", "notes.md - Visual Studio Code"));
        assert!(!breaks_paragraphs(
            "soffice.bin",
            "Sans nom 1 - LibreOffice Calc"
        ));
        assert!(!breaks_paragraphs("editors", "Classeur1.xlsx - ONLYOFFICE"));
    }

    #[test]
    fn line_breaks_split_the_typed_text() {
        assert_eq!(direct_lines("Bonjour."), ["Bonjour."]);
        assert_eq!(
            direct_lines("Courses :\r\n- pain\n- lait\n"),
            ["Courses :", "- pain", "- lait", ""]
        );
        assert_eq!(direct_lines("a\n\nb"), ["a", "", "b"]);
    }
}
