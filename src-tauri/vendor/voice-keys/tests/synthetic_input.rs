//! Tests d'intégration de la plateforme, pilotés par injection d'entrées synthétiques.
//!
//! Ces tests exercent le hook clavier réel de bout en bout : ils lancent un
//! `KeyboardListener`, injectent des entrées par `SendInput` et vérifient ce
//! qui sort du canal d'événements.
//!
//! Ils sont marqués `#[ignore]` car ils exigent une session Windows
//! interactive. À lancer sur la machine cible :
//!
//! ```sh
//! cargo test --test synthetic_input -- --ignored
//! ```
//!
//! Les injections ne doivent jamais taper dans la session où tournent les tests, ni la
//! perturber autrement : les paires appui/relâchement utilisent F20 (sans effet dans les terminaux ni
//! dans l'environnement de bureau) ;
//! les touches qui taperaient un caractère sont injectées en relâchements isolés, que le
//! hook bas niveau observe quand même mais qui ne produisent aucun caractère.

use std::time::{Duration, Instant};

use voice_keys::{Key, KeyboardListener};

/// Vide les événements de l'écouteur jusqu'à voir `key` dans le sens donné, ou
/// jusqu'au délai. Les autres événements (par exemple une vraie saisie de l'utilisateur pendant
/// l'exécution) sont ignorés au lieu de faire échouer le test.
fn saw_key_event(
    listener: &KeyboardListener,
    key: Key,
    is_key_down: bool,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match listener.recv_timeout(remaining) {
            Ok(event) => {
                if event.key == Some(key) && event.is_key_down == is_key_down {
                    return true;
                }
            }
            Err(_) => return false,
        }
    }
    false
}

mod windows_tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_MIDDLEUP, MOUSEINPUT, MOUSE_EVENT_FLAGS,
        VIRTUAL_KEY, VK_F20, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
        VK_MEDIA_STOP,
    };

    fn send_f20(key_up: bool) {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_F20,
                    wScan: 0,
                    dwFlags: if key_up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        assert_eq!(sent, 1, "SendInput failed");
    }

    #[test]
    #[ignore = "needs an interactive desktop session; run: cargo test --test synthetic_input -- --ignored"]
    fn injected_f20_reaches_listener() {
        let listener = KeyboardListener::new().expect("failed to spawn keyboard listener");
        // Laisse au fil du hook le temps d'installer les hooks ; spawn()
        // n'attend pas encore l'installation (lacune connue, voir les notes de revue).
        std::thread::sleep(Duration::from_millis(200));

        send_f20(false);
        assert!(
            saw_key_event(&listener, Key::F20, true, Duration::from_secs(2)),
            "did not observe injected F20 key-down"
        );

        send_f20(true);
        assert!(
            saw_key_event(&listener, Key::F20, false, Duration::from_secs(2)),
            "did not observe injected F20 key-up"
        );
    }

    /// Injecte un relâchement par scancode seul (wVk = 0, KEYEVENTF_SCANCODE) :
    /// Windows traduit le scancode en VK selon la disposition active,
    /// exactement comme arriverait au hook le relâchement d'une vraie touche. Un
    /// relâchement isolé ne produit aucun caractère, donc rien n'est tapé dans la session.
    fn send_scancode_key_up(scan: u16) {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: scan,
                    dwFlags: KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        assert_eq!(sent, 1, "SendInput failed");
    }

    /// Les *positions* des touches grave et apostrophe doivent donner Grave et Quote quel
    /// que soit le VK que la disposition active leur attribue (ticket amont #1516 :
    /// sur UK, la touche apostrophe envoie VK_OEM_3 et donnait Grave).
    ///
    /// Windows traduit le scancode injecté selon la disposition active,
    /// donc ce test prouve l'indépendance vis-à-vis de la disposition, quelle qu'elle soit
    /// (vérifié en direct sous US et sous UK sur la machine de développement d'origine).
    /// Il ne change pas lui-même de disposition : un changement par programme
    /// perturberait la session interactive où tourne le test et exigerait que
    /// l'autre disposition soit installée, donc il vérifie scancode par scancode.
    #[test]
    #[ignore = "needs an interactive desktop session; run: cargo test --test synthetic_input -- --ignored"]
    fn punctuation_scancodes_map_positionally() {
        const SC_GRAVE: u16 = 0x29; // à gauche de 1 (US `~, UK `¬)
        const SC_QUOTE: u16 = 0x28; // à droite de ; (US '", UK '@)

        let listener = KeyboardListener::new().expect("failed to spawn keyboard listener");
        std::thread::sleep(Duration::from_millis(200));

        send_scancode_key_up(SC_GRAVE);
        assert!(
            saw_key_event(&listener, Key::Grave, false, Duration::from_secs(2)),
            "grave-position scancode 0x29 did not map to Key::Grave"
        );

        send_scancode_key_up(SC_QUOTE);
        assert!(
            saw_key_event(&listener, Key::Quote, false, Duration::from_secs(2)),
            "quote-position scancode 0x28 did not map to Key::Quote"
        );
    }

    /// Injecte un événement isolé de bouton de souris d'après son drapeau. Reprend l'astuce
    /// du relâchement isolé du clavier : un relâchement de bouton sans appui préalable est quand même
    /// observé par le hook bas niveau mais n'a aucun effet dans la session.
    fn send_mouse_flag(flags: MOUSE_EVENT_FLAGS, mouse_data: u32) {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: mouse_data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        assert_eq!(sent, 1, "SendInput failed");
    }

    /// La voie du hook souris signale les transitions de bouton de bout en bout. Les boutons du milieu
    /// et X sont signalés sans condition (gauche et droit exigent un
    /// modificateur maintenu), donc un relâchement isolé du bouton du milieu est la sonde qui ne dérange rien.
    #[test]
    #[ignore = "needs an interactive desktop session; run: cargo test --test synthetic_input -- --ignored"]
    fn injected_mouse_button_reaches_listener() {
        let listener = KeyboardListener::new().expect("failed to spawn keyboard listener");
        std::thread::sleep(Duration::from_millis(200));

        send_mouse_flag(MOUSEEVENTF_MIDDLEUP, 0);
        assert!(
            saw_key_event(&listener, Key::MouseMiddle, false, Duration::from_secs(2)),
            "did not observe injected middle-button-up as Key::MouseMiddle"
        );
    }

    /// Injecte un relâchement isolé pour une touche virtuelle. Les actions multimédias (lecture/pause,
    /// piste suivante) se déclenchent à l'*appui*, donc un relâchement isolé est quand même observé par le
    /// hook sans piloter aucun média de la session en cours.
    fn send_vk_key_up(vk: VIRTUAL_KEY) {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        assert_eq!(sent, 1, "SendInput failed");
    }

    /// Les quatre touches virtuelles multimédias aboutissent à leurs variantes `Key` par la
    /// vraie voie WH_KEYBOARD_LL. N'atteint le hook que si le clavier ou le pilote
    /// livre les touches multimédias en codes VK (et non en WM_APPCOMMAND).
    #[test]
    #[ignore = "needs an interactive desktop session; run: cargo test --test synthetic_input -- --ignored"]
    fn injected_media_keys_reach_listener() {
        let listener = KeyboardListener::new().expect("failed to spawn keyboard listener");
        std::thread::sleep(Duration::from_millis(200));

        for (vk, key) in [
            (VK_MEDIA_PLAY_PAUSE, Key::PlayPause),
            (VK_MEDIA_STOP, Key::Stop),
            (VK_MEDIA_PREV_TRACK, Key::PrevTrack),
            (VK_MEDIA_NEXT_TRACK, Key::NextTrack),
        ] {
            send_vk_key_up(vk);
            assert!(
                saw_key_event(&listener, key, false, Duration::from_secs(2)),
                "did not observe injected media key {key} (vk {:#04x})",
                vk.0
            );
        }
    }
}
