//! Utilitaires de conversion des codes de touche virtuelle Windows

use crate::types::{Key, Modifiers};

/// Codes de touche virtuelle (Virtual Key) de Windows
#[allow(dead_code)]
mod vk {
    // Touches de contrôle
    pub const CANCEL: u16 = 0x03; // Ctrl+Pause / Ctrl+Attn
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const CLEAR: u16 = 0x0C; // 5 du pavé numérique avec Verr Num désactivé
    pub const RETURN: u16 = 0x0D;
    pub const SHIFT: u16 = 0x10;
    pub const CONTROL: u16 = 0x11;
    pub const MENU: u16 = 0x12; // Alt
    pub const PAUSE: u16 = 0x13; // Pause/Attn
    pub const CAPITAL: u16 = 0x14; // Verr Maj
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;

    // Touches de verrouillage
    pub const NUMLOCK: u16 = 0x90;
    pub const SCROLL: u16 = 0x91;

    // Touches de navigation
    pub const PRIOR: u16 = 0x21; // Page précédente
    pub const NEXT: u16 = 0x22; // Page suivante
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const SNAPSHOT: u16 = 0x2C; // Impr. écran
    pub const INSERT: u16 = 0x2D;
    pub const DELETE: u16 = 0x2E;

    // Les chiffres 0-9 vont de 0x30 à 0x39
    // Les lettres A-Z vont de 0x41 à 0x5A

    // Touches Windows
    pub const LWIN: u16 = 0x5B;
    pub const RWIN: u16 = 0x5C;
    pub const APPS: u16 = 0x5D; // touche de menu contextuel (Application)

    // Touches du pavé numérique
    pub const NUMPAD0: u16 = 0x60;
    pub const NUMPAD1: u16 = 0x61;
    pub const NUMPAD2: u16 = 0x62;
    pub const NUMPAD3: u16 = 0x63;
    pub const NUMPAD4: u16 = 0x64;
    pub const NUMPAD5: u16 = 0x65;
    pub const NUMPAD6: u16 = 0x66;
    pub const NUMPAD7: u16 = 0x67;
    pub const NUMPAD8: u16 = 0x68;
    pub const NUMPAD9: u16 = 0x69;
    pub const MULTIPLY: u16 = 0x6A;
    pub const ADD: u16 = 0x6B;
    pub const SUBTRACT: u16 = 0x6D;
    pub const DECIMAL: u16 = 0x6E;
    pub const DIVIDE: u16 = 0x6F;

    // Touches de fonction
    pub const F1: u16 = 0x70;
    pub const F2: u16 = 0x71;
    pub const F3: u16 = 0x72;
    pub const F4: u16 = 0x73;
    pub const F5: u16 = 0x74;
    pub const F6: u16 = 0x75;
    pub const F7: u16 = 0x76;
    pub const F8: u16 = 0x77;
    pub const F9: u16 = 0x78;
    pub const F10: u16 = 0x79;
    pub const F11: u16 = 0x7A;
    pub const F12: u16 = 0x7B;
    pub const F13: u16 = 0x7C;
    pub const F14: u16 = 0x7D;
    pub const F15: u16 = 0x7E;
    pub const F16: u16 = 0x7F;
    pub const F17: u16 = 0x80;
    pub const F18: u16 = 0x81;
    pub const F19: u16 = 0x82;
    pub const F20: u16 = 0x83;
    pub const F21: u16 = 0x84;
    pub const F22: u16 = 0x85;
    pub const F23: u16 = 0x86;
    pub const F24: u16 = 0x87;

    // Variantes gauche/droite des modificateurs
    pub const LSHIFT: u16 = 0xA0;
    pub const RSHIFT: u16 = 0xA1;
    pub const LCONTROL: u16 = 0xA2;
    pub const RCONTROL: u16 = 0xA3;
    pub const LMENU: u16 = 0xA4; // Alt gauche
    pub const RMENU: u16 = 0xA5; // Alt droit

    // Touches OEM (ponctuation, disposition de clavier US)
    pub const OEM_1: u16 = 0xBA; // ;:
    pub const OEM_PLUS: u16 = 0xBB; // =+
    pub const OEM_COMMA: u16 = 0xBC; // ,<
    pub const OEM_MINUS: u16 = 0xBD; // -_
    pub const OEM_PERIOD: u16 = 0xBE; // .>
    pub const OEM_2: u16 = 0xBF; // /?
    pub const OEM_3: u16 = 0xC0; // `~
    pub const OEM_4: u16 = 0xDB; // [{
    pub const OEM_5: u16 = 0xDC; // \|
    pub const OEM_6: u16 = 0xDD; // ]}
    pub const OEM_7: u16 = 0xDE; // '"
    pub const OEM_8: u16 = 0xDF;
    pub const OEM_102: u16 = 0xE2; // touche supplémentaire ISO (entre Shift gauche et Z)
}

/// Codes « make » du jeu de scancodes 1 pour les positions des touches de ponctuation.
///
/// Les scancodes identifient la position physique de la touche et ne bougent jamais avec la
/// disposition active, comme les keycodes virtuels de macOS et les codes evdev (tous deux
/// positionnels). Les noms suivent la légende de la disposition US pour chaque position.
#[allow(dead_code)]
mod sc {
    pub const GRAVE: u32 = 0x29; // à gauche de 1 (US `~, UK `¬)
    pub const MINUS: u32 = 0x0C;
    pub const EQUAL: u32 = 0x0D;
    pub const LEFT_BRACKET: u32 = 0x1A;
    pub const RIGHT_BRACKET: u32 = 0x1B;
    pub const BACKSLASH: u32 = 0x2B; // ANSI \| au-dessus d'Entrée ; ISO #~ à côté d'Entrée
    pub const SEMICOLON: u32 = 0x27;
    pub const QUOTE: u32 = 0x28; // à droite de ; (US '", UK '@)
    pub const COMMA: u32 = 0x33;
    pub const PERIOD: u32 = 0x34;
    pub const SLASH: u32 = 0x35;
    pub const ISO_SECTION: u32 = 0x56; // touche supplémentaire ISO entre Shift gauche et Z
    pub const LCONTROL: u32 = 0x1D;
}

/// Scancode du Ctrl gauche fantôme que Windows synthétise autour de chaque
/// appui ou relâchement d'Alt droit sur les dispositions à AltGr : le code make de LCtrl (0x1D) avec
/// le bit 9 levé. Capturé en direct sur une disposition UK : la paire arrive avec des horodatages
/// identiques. Les vrais appuis sur Ctrl gauche portent 0x1D seul.
pub const ALTGR_PHANTOM_CTRL_SCANCODE: u32 = 0x21D;

/// Vrai pour l'événement Ctrl gauche synthétique injecté par la gestion d'AltGr.
/// Ces événements ne traduisent aucune intention : l'utilisateur n'a appuyé que sur Alt droit,
/// donc l'écouteur les écarte entièrement.
pub fn is_altgr_phantom_ctrl(vk_code: u16, scan_code: u32) -> bool {
    vk_code == vk::LCONTROL && scan_code == ALTGR_PHANTOM_CTRL_SCANCODE
}

/// Vrai pour les VK que Windows attribue aux touches de ponctuation qui dépendent de la disposition.
fn is_punctuation_vk(vk_code: u16) -> bool {
    matches!(
        vk_code,
        vk::OEM_1
            | vk::OEM_PLUS
            | vk::OEM_COMMA
            | vk::OEM_MINUS
            | vk::OEM_PERIOD
            | vk::OEM_2
            | vk::OEM_3
            | vk::OEM_4
            | vk::OEM_5
            | vk::OEM_6
            | vk::OEM_7
            | vk::OEM_8
            | vk::OEM_102
    )
}

/// Associe une position de touche de ponctuation (jeu de scancodes 1, non étendu) à une Key.
fn punctuation_scancode_to_key(scan_code: u32) -> Option<Key> {
    match scan_code {
        sc::GRAVE => Some(Key::Grave),
        sc::MINUS => Some(Key::Minus),
        sc::EQUAL => Some(Key::Equal),
        sc::LEFT_BRACKET => Some(Key::LeftBracket),
        sc::RIGHT_BRACKET => Some(Key::RightBracket),
        // La touche ISO #~ (à côté d'Entrée sur les claviers UK) partage le scancode 0x2B
        // avec la touche ANSI \| : c'est la même position logique (macOS
        // signale lui aussi les deux comme kVK_ANSI_Backslash), donc les deux donnent
        // Backslash.
        sc::BACKSLASH => Some(Key::Backslash),
        sc::SEMICOLON => Some(Key::Semicolon),
        sc::QUOTE => Some(Key::Quote),
        sc::COMMA => Some(Key::Comma),
        sc::PERIOD => Some(Key::Period),
        sc::SLASH => Some(Key::Slash),
        sc::ISO_SECTION => Some(Key::Section),
        _ => None,
    }
}

/// Associe un événement clavier Windows à une Key.
///
/// Les touches de ponctuation sont associées d'après leur scancode (position physique) :
/// leurs keycodes virtuels (VK_OEM_*) bougent avec la disposition active, donc par exemple
/// sur UK la touche `¬ (VK_OEM_8) et la touche '@ (VK_OEM_3) donneraient toutes deux
/// Grave avec une correspondance par VK, et Quote serait inaccessible depuis la
/// touche apostrophe. La correspondance par position donne ce que donnent les keycodes
/// virtuels de macOS et les codes evdev, eux aussi positionnels.
///
/// Tout le reste (lettres, chiffres, touches F, navigation, pavé numérique) reste sur la
/// correspondance par VK : ces VK sont stables d'une disposition à l'autre, et passer les lettres
/// à la correspondance par position (par exemple le Q physique d'un AZERTY qui donnerait A) est
/// une décision de comportement plus lourde, volontairement reportée.
///
/// La voie du scancode n'est prise que si le VK est une touche de ponctuation OEM, pour qu'une
/// disposition qui place une lettre sur l'une de ces positions (par exemple le M de l'AZERTY sur
/// la position du point-virgule) continue de donner la lettre.
pub fn map_key(vk_code: u16, scan_code: u32, is_extended: bool) -> Option<Key> {
    // Les scancodes étendus forment un espace de noms à part (par exemple E0 35 est la division
    // du pavé numérique, pas la position de la barre oblique), donc seuls les événements non étendus
    // prennent la voie positionnelle.
    if !is_extended && is_punctuation_vk(vk_code) {
        if let Some(key) = punctuation_scancode_to_key(scan_code) {
            return Some(key);
        }
        // VK OEM sur une position inconnue (la disposition a mis de la ponctuation sur une
        // touche inhabituelle) : repli sur la correspondance par VK, au mieux.
    }
    vk_to_key(vk_code, is_extended)
}

/// Convertit un code de touche virtuelle Windows en Key.
///
/// L'indicateur `is_extended` distingue des touches comme l'Entrée du pavé numérique et l'Entrée principale.
///
/// Les branches de ponctuation suivent ici la disposition US ; on n'y arrive qu'en
/// repli de `map_key`, quand la position du scancode est inconnue.
fn vk_to_key(vk_code: u16, is_extended: bool) -> Option<Key> {
    match vk_code {
        // Lettres A-Z (0x41-0x5A)
        0x41 => Some(Key::A),
        0x42 => Some(Key::B),
        0x43 => Some(Key::C),
        0x44 => Some(Key::D),
        0x45 => Some(Key::E),
        0x46 => Some(Key::F),
        0x47 => Some(Key::G),
        0x48 => Some(Key::H),
        0x49 => Some(Key::I),
        0x4A => Some(Key::J),
        0x4B => Some(Key::K),
        0x4C => Some(Key::L),
        0x4D => Some(Key::M),
        0x4E => Some(Key::N),
        0x4F => Some(Key::O),
        0x50 => Some(Key::P),
        0x51 => Some(Key::Q),
        0x52 => Some(Key::R),
        0x53 => Some(Key::S),
        0x54 => Some(Key::T),
        0x55 => Some(Key::U),
        0x56 => Some(Key::V),
        0x57 => Some(Key::W),
        0x58 => Some(Key::X),
        0x59 => Some(Key::Y),
        0x5A => Some(Key::Z),

        // Chiffres 0-9 (0x30-0x39)
        0x30 => Some(Key::Num0),
        0x31 => Some(Key::Num1),
        0x32 => Some(Key::Num2),
        0x33 => Some(Key::Num3),
        0x34 => Some(Key::Num4),
        0x35 => Some(Key::Num5),
        0x36 => Some(Key::Num6),
        0x37 => Some(Key::Num7),
        0x38 => Some(Key::Num8),
        0x39 => Some(Key::Num9),

        // Touches multimédias
        0xB3 => Some(Key::PlayPause),
        0xB2 => Some(Key::Stop),
        0xB1 => Some(Key::PrevTrack),
        0xB0 => Some(Key::NextTrack),

        // Touches du pavé numérique : toujours distinctes des touches principales
        vk::NUMPAD0 => Some(Key::Keypad0),
        vk::NUMPAD1 => Some(Key::Keypad1),
        vk::NUMPAD2 => Some(Key::Keypad2),
        vk::NUMPAD3 => Some(Key::Keypad3),
        vk::NUMPAD4 => Some(Key::Keypad4),
        vk::NUMPAD5 => Some(Key::Keypad5),
        vk::NUMPAD6 => Some(Key::Keypad6),
        vk::NUMPAD7 => Some(Key::Keypad7),
        vk::NUMPAD8 => Some(Key::Keypad8),
        vk::NUMPAD9 => Some(Key::Keypad9),
        vk::MULTIPLY => Some(Key::KeypadMultiply),
        vk::ADD => Some(Key::KeypadPlus),
        vk::SUBTRACT => Some(Key::KeypadMinus),
        vk::DECIMAL => Some(Key::KeypadDecimal),
        vk::DIVIDE => Some(Key::KeypadDivide),
        // Le 5 du pavé numérique avec Verr Num désactivé donne VK_CLEAR (les autres touches du
        // pavé donnent leurs VK de navigation et correspondent aux touches de navigation ci-dessus).
        // KeypadClear est la Key la plus proche de cette fonction.
        vk::CLEAR => Some(Key::KeypadClear),

        // Entrée : l'indicateur étendu désigne l'Entrée du pavé numérique
        vk::RETURN if is_extended => Some(Key::KeypadEnter),
        vk::RETURN => Some(Key::Return),

        // Touches de fonction
        vk::F1 => Some(Key::F1),
        vk::F2 => Some(Key::F2),
        vk::F3 => Some(Key::F3),
        vk::F4 => Some(Key::F4),
        vk::F5 => Some(Key::F5),
        vk::F6 => Some(Key::F6),
        vk::F7 => Some(Key::F7),
        vk::F8 => Some(Key::F8),
        vk::F9 => Some(Key::F9),
        vk::F10 => Some(Key::F10),
        vk::F11 => Some(Key::F11),
        vk::F12 => Some(Key::F12),
        vk::F13 => Some(Key::F13),
        vk::F14 => Some(Key::F14),
        vk::F15 => Some(Key::F15),
        vk::F16 => Some(Key::F16),
        vk::F17 => Some(Key::F17),
        vk::F18 => Some(Key::F18),
        vk::F19 => Some(Key::F19),
        vk::F20 => Some(Key::F20),
        vk::F21 => Some(Key::F21),
        vk::F22 => Some(Key::F22),
        vk::F23 => Some(Key::F23),
        vk::F24 => Some(Key::F24),

        // Touches spéciales
        vk::BACK => Some(Key::Delete), // Retour arrière
        vk::DELETE => Some(Key::ForwardDelete),
        vk::INSERT => Some(Key::Insert),
        vk::PAUSE => Some(Key::Pause),
        vk::CANCEL => Some(Key::Pause), // Ctrl+Pause
        vk::TAB => Some(Key::Tab),
        vk::ESCAPE => Some(Key::Escape),
        vk::SPACE => Some(Key::Space),
        vk::PRIOR => Some(Key::PageUp),
        vk::NEXT => Some(Key::PageDown),
        vk::END => Some(Key::End),
        vk::HOME => Some(Key::Home),
        vk::LEFT => Some(Key::LeftArrow),
        vk::UP => Some(Key::UpArrow),
        vk::RIGHT => Some(Key::RightArrow),
        vk::DOWN => Some(Key::DownArrow),
        // Alt+Impr. écran change le scancode mais garde VK_SNAPSHOT, donc les deux
        // arrivent dans cette branche.
        vk::SNAPSHOT => Some(Key::PrintScreen),
        vk::APPS => Some(Key::ContextMenu),

        // Ponctuation (touches OEM, lecture en disposition US ; normalement
        // remplacée par la correspondance par position de `map_key`)
        vk::OEM_1 => Some(Key::Semicolon),
        vk::OEM_PLUS => Some(Key::Equal),
        vk::OEM_COMMA => Some(Key::Comma),
        vk::OEM_MINUS => Some(Key::Minus),
        vk::OEM_PERIOD => Some(Key::Period),
        vk::OEM_2 => Some(Key::Slash),
        vk::OEM_3 => Some(Key::Grave),
        vk::OEM_4 => Some(Key::LeftBracket),
        vk::OEM_5 => Some(Key::Backslash),
        vk::OEM_6 => Some(Key::RightBracket),
        vk::OEM_7 => Some(Key::Quote),
        vk::OEM_8 => Some(Key::Grave),
        vk::OEM_102 => Some(Key::Section), // touche supplémentaire ISO

        // Touches de verrouillage
        vk::CAPITAL => Some(Key::CapsLock),
        vk::NUMLOCK => Some(Key::NumLock),
        vk::SCROLL => Some(Key::ScrollLock),

        _ => None,
    }
}

/// Convertit un code de touche virtuelle Windows en Modifier latéralisé
///
/// Les événements Ctrl fantômes d'AltGr doivent être filtrés avec `is_altgr_phantom_ctrl`
/// avant de consulter cette fonction : d'après le seul VK, ils ressemblent à un vrai Ctrl gauche.
pub fn vk_to_modifier(vk_code: u16) -> Option<Modifiers> {
    match vk_code {
        vk::LSHIFT => Some(Modifiers::SHIFT_LEFT),
        vk::RSHIFT => Some(Modifiers::SHIFT_RIGHT),
        vk::SHIFT => Some(Modifiers::SHIFT_LEFT), // le générique se replie sur la gauche
        vk::LCONTROL => Some(Modifiers::CTRL_LEFT),
        vk::RCONTROL => Some(Modifiers::CTRL_RIGHT),
        vk::CONTROL => Some(Modifiers::CTRL_LEFT),
        vk::LMENU => Some(Modifiers::OPT_LEFT),
        vk::RMENU => Some(Modifiers::OPT_RIGHT),
        vk::MENU => Some(Modifiers::OPT_LEFT),
        vk::LWIN => Some(Modifiers::CMD_LEFT),
        vk::RWIN => Some(Modifiers::CMD_RIGHT),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Les touches de ponctuation correspondent à leur position physique, quel que soit le VK OEM que
    // la disposition active leur attribue. Les paires VK/scancode ci-dessous ont été capturées en direct
    // (diagnostic-session-2026-07-06.md) ou tirées des tables des dispositions US et UK.

    #[test]
    fn grave_position_maps_to_grave_on_us_and_uk() {
        // Touche US `~ : VK_OEM_3. Touche UK `¬ : VK_OEM_8. Même position.
        assert_eq!(map_key(vk::OEM_3, sc::GRAVE, false), Some(Key::Grave));
        assert_eq!(map_key(vk::OEM_8, sc::GRAVE, false), Some(Key::Grave));
    }

    #[test]
    fn quote_position_maps_to_quote_on_us_and_uk() {
        // Touche US '" : VK_OEM_7. Touche UK '@ : VK_OEM_3, le VK qui faisait donner
        // Grave aux deux touches UK avant la correspondance par position (ticket amont #1516).
        assert_eq!(map_key(vk::OEM_7, sc::QUOTE, false), Some(Key::Quote));
        assert_eq!(map_key(vk::OEM_3, sc::QUOTE, false), Some(Key::Quote));
    }

    #[test]
    fn iso_hash_key_maps_to_backslash() {
        // La touche UK #~ (VK_OEM_7, à côté d'Entrée) partage la position 0x2B avec la
        // touche ANSI \|.
        assert_eq!(
            map_key(vk::OEM_7, sc::BACKSLASH, false),
            Some(Key::Backslash)
        );
        assert_eq!(
            map_key(vk::OEM_5, sc::BACKSLASH, false),
            Some(Key::Backslash)
        );
    }

    #[test]
    fn remaining_punctuation_positions_map_positionally() {
        assert_eq!(map_key(vk::OEM_MINUS, sc::MINUS, false), Some(Key::Minus));
        assert_eq!(map_key(vk::OEM_PLUS, sc::EQUAL, false), Some(Key::Equal));
        assert_eq!(
            map_key(vk::OEM_4, sc::LEFT_BRACKET, false),
            Some(Key::LeftBracket)
        );
        assert_eq!(
            map_key(vk::OEM_6, sc::RIGHT_BRACKET, false),
            Some(Key::RightBracket)
        );
        assert_eq!(
            map_key(vk::OEM_1, sc::SEMICOLON, false),
            Some(Key::Semicolon)
        );
        assert_eq!(map_key(vk::OEM_COMMA, sc::COMMA, false), Some(Key::Comma));
        assert_eq!(
            map_key(vk::OEM_PERIOD, sc::PERIOD, false),
            Some(Key::Period)
        );
        assert_eq!(map_key(vk::OEM_2, sc::SLASH, false), Some(Key::Slash));
        assert_eq!(
            map_key(vk::OEM_102, sc::ISO_SECTION, false),
            Some(Key::Section)
        );
    }

    #[test]
    fn letters_stay_on_vk_mapping_even_on_punctuation_positions() {
        // L'AZERTY met M sur la position du point-virgule : il doit rester M.
        assert_eq!(map_key(0x4D, sc::SEMICOLON, false), Some(Key::M));
        // Le QWERTZ allemand met Z sur la position du Y américain ; les VK de lettre l'emportent.
        assert_eq!(map_key(0x5A, 0x15, false), Some(Key::Z));
    }

    #[test]
    fn oem_vk_on_unknown_position_falls_back_to_vk_mapping() {
        // Une disposition qui met de la ponctuation sur une position hors de la table (par exemple
        // le ö hongrois sur la touche 0, scancode 0x0B) utilise la lecture du VK en disposition US.
        assert_eq!(map_key(vk::OEM_1, 0x0B, false), Some(Key::Semicolon));
    }

    #[test]
    fn extended_events_skip_the_positional_table() {
        // Les scancodes préfixés par E0 forment un autre espace de noms ; un événement étendu
        // ne doit pas être pris pour une position de ponctuation.
        assert_eq!(map_key(vk::OEM_2, sc::SLASH, true), Some(Key::Slash));
        // La division du pavé numérique (VK_DIVIDE, E0 35) n'est pas du tout un VK OEM.
        assert_eq!(
            map_key(vk::DIVIDE, sc::SLASH, true),
            Some(Key::KeypadDivide)
        );
    }

    #[test]
    fn f21_to_f24_map() {
        assert_eq!(map_key(vk::F21, 0, false), Some(Key::F21));
        assert_eq!(map_key(vk::F22, 0, false), Some(Key::F22));
        assert_eq!(map_key(vk::F23, 0, false), Some(Key::F23));
        assert_eq!(map_key(vk::F24, 0, false), Some(Key::F24));
    }

    #[test]
    fn pause_and_ctrl_pause_map_to_pause() {
        // Touche Pause/Attn : touche virtuelle VK_PAUSE (0x13), scancode 0x45
        // (séquence make E1 1D 45, préfixée par E1, donc non étendue).
        assert_eq!(map_key(vk::PAUSE, 0x45, false), Some(Key::Pause));
        // Particularité de Windows : tant que Ctrl est maintenu, il réécrit la touche virtuelle de
        // Pause de VK_PAUSE (0x13) en VK_CANCEL (0x03), un vieil usage où
        // Ctrl+Break servait à annuler. Le scancode change aussi : E0 46, donc 0x46
        // avec l'indicateur étendu levé. Ramener VK_CANCEL à Pause permet à un raccourci
        // Ctrl+Pause de se résoudre en Key::Pause avec le modificateur Ctrl maintenu.
        assert_eq!(map_key(vk::CANCEL, 0x46, true), Some(Key::Pause));
    }

    #[test]
    fn printscreen_and_context_menu_map() {
        // Impr. écran : VK_SNAPSHOT, E0 37. Alt+Impr. écran : même VK, scancode 0x54.
        assert_eq!(map_key(vk::SNAPSHOT, 0x37, true), Some(Key::PrintScreen));
        assert_eq!(map_key(vk::SNAPSHOT, 0x54, false), Some(Key::PrintScreen));
        // Touche de menu contextuel : VK_APPS, E0 5D.
        assert_eq!(map_key(vk::APPS, 0x5D, true), Some(Key::ContextMenu));
    }

    #[test]
    fn numpad5_without_numlock_maps_to_keypad_clear() {
        // VK_CLEAR, scancode 0x4C, non étendu.
        assert_eq!(map_key(vk::CLEAR, 0x4C, false), Some(Key::KeypadClear));
    }

    #[test]
    fn altgr_phantom_ctrl_is_detected() {
        assert!(is_altgr_phantom_ctrl(
            vk::LCONTROL,
            ALTGR_PHANTOM_CTRL_SCANCODE
        ));
    }

    #[test]
    fn real_ctrl_events_are_not_phantom() {
        // Vrai Ctrl gauche : code make seul, sans bit 9.
        assert!(!is_altgr_phantom_ctrl(vk::LCONTROL, sc::LCONTROL));
        // Ctrl droit ne participe jamais à la synthèse d'AltGr.
        assert!(!is_altgr_phantom_ctrl(
            vk::RCONTROL,
            ALTGR_PHANTOM_CTRL_SCANCODE
        ));
    }
}
