//! Implémentation du hook clavier bas niveau de Windows

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    MsgWaitForMultipleObjects, PeekMessageW, RegisterClassW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG, MSLLHOOKSTRUCT, PM_REMOVE,
    QS_ALLINPUT, WH_KEYBOARD_LL, WH_MOUSE_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_POWERBROADCAST, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW,
};

use crate::error::Result;
use crate::platform::state::{
    release_events, stale_modifiers, stuck_after_blocked_release, swallow_modifier_event,
    BlockingHotkeys, RECONCILABLE,
};
use crate::types::{Key, KeyEvent, Modifiers};

use super::keycode::{is_altgr_phantom_ctrl, map_key, vk_to_modifier};

const HOOK_LOOP_TIMEOUT_MS: u32 = 10;

/// Voice patch : délai avant de vérifier qu'un relâchement de modificateur bloqué par le hook
/// a bien atteint le système. Laisse le temps au relâchement renvoyé après un masque
/// (`send_mask_then_release`) d'être traité.
const BLOCKED_RELEASE_CHECK_DELAY: Duration = Duration::from_millis(100);

/// Modificateurs dont un appui-relâchement isolé fait activer un menu par le shell :
/// Win ouvre le menu Démarrer, Alt donne le focus à la barre de menus de la fenêtre active.
const MENU_MODIFIERS: Modifiers = Modifiers::CMD.union(Modifiers::OPT);

/// Touche virtuelle non attribuée, injectée comme « masque de menu » (la touche de masque
/// par défaut d'AutoHotkey). Le shell arme son menu quand une paire appui→relâchement de Win/Alt
/// passe sans autre touche entre les deux ; quand on avale la vraie touche d'un raccourci Win/Alt,
/// on substitue cette frappe inerte pour que le relâchement du modificateur ne se lise
/// plus comme un appui isolé (ticket amont #917). Le VK ne correspond à rien dans
/// ce crate (`vk_to_modifier` et `map_key` renvoient tous deux None), donc même
/// sans le marqueur dwExtraInfo, il ne pourrait jamais être bloqué en route vers
/// le shell.
const MENU_MASK_VK: u16 = 0xE8;

/// Marqueur dwExtraInfo apposé sur les événements de masque injectés, pour que le hook clavier
/// reconnaisse ses propres injections et les laisse passer sans y toucher
/// (« HKMM » en ASCII).
const MENU_MASK_EXTRA_INFO: usize = 0x484B_4D4D;

// Plomberie des notifications de session WTS, absente des liaisons de la crate `windows`.
const NOTIFY_FOR_THIS_SESSION: u32 = 0;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
// Valeurs de wParam de WM_WTSSESSION_CHANGE (wtsapi32.h).
const WTS_CONSOLE_CONNECT: usize = 0x1;
const WTS_REMOTE_CONNECT: usize = 0x3;
const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;
// Valeurs de wParam de WM_POWERBROADCAST (winuser.h) : les constantes PBT_* se trouvent
// derrière la feature Win32_System_Power, qui ne vaut pas la peine d'être activée pour deux valeurs.
// RESUMEAUTOMATIC se déclenche à chaque réveil ; RESUMESUSPEND ne le suit que si le
// réveil vient de l'utilisateur.
const PBT_APMRESUMESUSPEND: usize = 0x7;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;

/// Les touches de modificateur latéralisées que l'on suit, avec leurs codes
/// de touche virtuelle. Dans l'ordre de `state::MODIFIER_RELEASE_ORDER`.
const MODIFIER_KEYS: [(VIRTUAL_KEY, Modifiers); 8] = [
    (VK_LWIN, Modifiers::CMD_LEFT),
    (VK_RWIN, Modifiers::CMD_RIGHT),
    (VK_LSHIFT, Modifiers::SHIFT_LEFT),
    (VK_RSHIFT, Modifiers::SHIFT_RIGHT),
    (VK_LCONTROL, Modifiers::CTRL_LEFT),
    (VK_RCONTROL, Modifiers::CTRL_RIGHT),
    (VK_LMENU, Modifiers::OPT_LEFT),
    (VK_RMENU, Modifiers::OPT_RIGHT),
];

/// État local au fil pour le rappel du hook clavier.
///
/// Les hooks bas niveau de Windows exigent une fonction de rappel à la signature précise,
/// donc on passe par un stockage local au fil pour accéder à notre état depuis le rappel.
struct HookContext {
    event_sender: Sender<KeyEvent>,
    current_modifiers: Modifiers,
    blocking_hotkeys: Option<BlockingHotkeys>,
    /// Le Ctrl gauche fantôme d'AltGr est actuellement maintenu. Le hook écarte les
    /// événements du fantôme lui-même, mais GetAsyncKeyState signale encore LCtrl comme
    /// enfoncé tant qu'AltGr est maintenu, donc la réconciliation ne doit pas l'adopter.
    altgr_phantom_ctrl: bool,
    /// Un masque de menu a été injecté pour le maintien Win/Alt en cours. Un seul par
    /// maintien désamorce l'heuristique de menu du shell pour tout le maintien ; remis à zéro
    /// dès qu'aucun modificateur Win/Alt n'est plus maintenu.
    menu_mask_sent: bool,
    /// Touches de modificateur dont l'appui a été bloqué comme raccourci (ou partie d'un raccourci)
    /// de modificateurs seuls. Leurs appuis répétés et leur relâchement sont bloqués aussi :
    /// laisser passer les répétitions donne à l'application une paire appui→relâchement d'Alt sans rien
    /// entre les deux, ce qui se lit comme un appui isolé sur Alt et active la barre de menus
    /// (ticket amont #2319).
    ///
    /// Un appui bloqué n'atteint jamais l'état asynchrone des touches du système, donc
    /// GetAsyncKeyState signale ces touches comme relâchées tant qu'elles sont
    /// maintenues. La réconciliation les compte plutôt comme maintenues (ticket amont #2398).
    swallowed_modifiers: Modifiers,
    /// Voice patch : modificateurs dont le hook a bloqué le relâchement, à vérifier à
    /// `release_check_at` (voir `repair_blocked_releases`).
    blocked_releases: Modifiers,
    release_check_at: Option<Instant>,
}

thread_local! {
    static HOOK_CONTEXT: std::cell::RefCell<Option<HookContext>> = const { std::cell::RefCell::new(None) };

    /// Levé par `watcher_wndproc` quand un message livré par SendMessage
    /// (qui contourne la file) demande une réinstallation des hooks. La boucle de messages
    /// possède les handles des hooks, donc la wndproc ne peut que demander la réinstallation,
    /// pas la faire. Local au fil : la wndproc tourne sur le fil du hook, et
    /// un second écouteur du même processus ne doit pas voir les demandes de celui-ci.
    static REINSTALL_REQUESTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Prend (et efface) une demande de réinstallation des hooks en attente, venue de la wndproc.
fn take_reinstall_request() -> bool {
    REINSTALL_REQUESTED.with(|flag| flag.replace(false))
}

/// Ce qu'a observé la vidange de la file de messages du fil.
#[derive(Default)]
struct DrainOutcome {
    /// WM_QUIT reçu : sortir de la boucle de messages.
    quit: bool,
    /// Un changement de session (verrouillage, déverrouillage, connexion) ou une sortie de veille
    /// a eu lieu : réconcilier l'état des modificateurs, car les relâchements sur le bureau
    /// sécurisé (ou d'avant une mise en veille) n'atteignent jamais le hook.
    reconcile: bool,
    /// Le bureau interactif est revenu (déverrouillage, connexion en console ou à distance, ou
    /// sortie de veille) : réinstaller les hooks au cas où Windows les aurait retirés
    /// en silence.
    reinstall_hooks: bool,
}

/// Vide tous les messages en attente du fil.
fn drain_thread_messages(msg: &mut MSG) -> DrainOutcome {
    let mut outcome = DrainOutcome::default();
    unsafe {
        while PeekMessageW(msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                outcome.quit = true;
                return outcome;
            }
            if msg.message == WM_WTSSESSION_CHANGE {
                match msg.wParam.0 {
                    WTS_SESSION_LOCK => outcome.reconcile = true,
                    WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => {
                        outcome.reconcile = true;
                        outcome.reinstall_hooks = true;
                    }
                    _ => {}
                }
            }
            // WM_POWERBROADCAST est documenté comme envoyé, pas posté, donc la
            // wndproc est la voie de livraison attendue ; cette branche est un filet de
            // sécurité peu coûteux, au cas où une version de Windows le posterait.
            if msg.message == WM_POWERBROADCAST
                && matches!(msg.wParam.0, PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC)
            {
                outcome.reconcile = true;
                outcome.reinstall_hooks = true;
            }
            let _ = TranslateMessage(msg);
            DispatchMessageW(msg);
        }
    }
    outcome
}

/// Attend de nouvelles entrées ou de nouveaux messages, ou l'expiration du délai.
fn wait_for_message_or_timeout(timeout_ms: u32) {
    unsafe {
        let _ = MsgWaitForMultipleObjects(None, false, timeout_ms, QS_ALLINPUT);
    }
}

/// Relève quelles touches de modificateur suivies sont physiquement maintenues en ce moment.
///
/// Note : si le bureau du fil appelant n'est pas actif (par exemple quand le bureau sécurisé de
/// l'écran de verrouillage est affiché), GetAsyncKeyState signale toutes les touches comme relâchées,
/// ce qui est la bonne réponse pour notre usage : tout considérer comme relâché.
fn physical_modifiers() -> Modifiers {
    let mut held = Modifiers::empty();
    for (vk, modifier) in MODIFIER_KEYS {
        // Bit de poids fort levé = touche actuellement enfoncée.
        if unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000 != 0 {
            held |= modifier;
        }
    }
    held
}

/// Modificateurs physiquement maintenus dont on a manqué l'appui et qu'il faut adopter.
/// (`stale_modifiers`/`release_events`, l'autre moitié de la réconciliation,
/// se trouvent dans crate::platform::state.)
///
/// Tant que le Ctrl gauche fantôme d'AltGr est maintenu, CTRL_LEFT est exclu : il est
/// physiquement enfoncé d'après GetAsyncKeyState, mais l'utilisateur n'a appuyé que sur Alt
/// droit. Un vrai appui sur Ctrl gauche pendant ce temps lève quand même CTRL_LEFT
/// par son propre événement de hook (qui porte un scancode non fantôme).
fn adoptable_modifiers(
    tracked: Modifiers,
    physical: Modifiers,
    altgr_phantom_ctrl: bool,
) -> Modifiers {
    let mut adopt = physical & RECONCILABLE & !tracked;
    if altgr_phantom_ctrl {
        adopt &= !Modifiers::CTRL_LEFT;
    }
    adopt
}

/// Réconcilie les modificateurs suivis avec l'état physique du clavier.
///
/// Corrige la dérive due aux événements manqués : les passages au bureau sécurisé avalent
/// des relâchements (Win+L livre l'appui sur Win, mais son relâchement a lieu sur le bureau
/// sécurisé), ce qui laisse des modificateurs coincés jusqu'à ce que l'utilisateur appuie
/// de nouveau dessus.
///
/// Les modificateurs périmés sont effacés par des événements synthétiques de relâchement, pour que
/// les consommateurs qui suivent l'état appui/relâchement se rétablissent ; les appuis manqués sont
/// adoptés en silence et voyagent avec le prochain vrai événement.
///
/// Micro-course connue : GetAsyncKeyState lit l'état *maintenant*, pas au moment
/// où l'événement traité a été produit, donc un modificateur enfoncé dans la
/// fenêtre de moins d'une milliseconde entre l'entrée d'une frappe dans la file et l'exécution
/// de son rappel de hook est adopté sur l'événement de cette frappe antérieure. Elle se
/// corrige d'elle-même (l'événement propre du modificateur arrive juste après) et
/// reste inévitable avec cette API ; macOS l'évite car les drapeaux CGEvent sont
/// apposés à chaque événement.
fn reconcile_modifiers(ctx: &mut HookContext) {
    let physical = physical_modifiers();
    // Le Ctrl fantôme n'existe que tant qu'AltGr est maintenu ; si LCtrl se lit comme relâché,
    // le fantôme a disparu (couvre un relâchement du fantôme avalé par un passage au bureau
    // sécurisé, qui sinon empêcherait l'adoption de CTRL_LEFT
    // pour toujours).
    if ctx.altgr_phantom_ctrl && !physical.contains(Modifiers::CTRL_LEFT) {
        ctx.altgr_phantom_ctrl = false;
    }
    // Un modificateur avalé se lit comme relâché dans l'état asynchrone des touches tant que
    // l'utilisateur le maintient ; c'est de notre fait, pas un relâchement manqué.
    for event in release_events(
        ctx.current_modifiers,
        stale_modifiers(ctx.current_modifiers, physical | ctx.swallowed_modifiers),
    ) {
        ctx.current_modifiers = event.modifiers;
        let _ = ctx.event_sender.send(event);
    }
    ctx.current_modifiers |=
        adoptable_modifiers(ctx.current_modifiers, physical, ctx.altgr_phantom_ctrl);
    // Un relâchement de Win/Alt avalé par un passage au bureau sécurisé termine le maintien
    // sans que la branche des modificateurs l'observe ; on efface ici le drapeau de masque pour que
    // le maintien suivant ait son propre masque.
    if !ctx.current_modifiers.intersects(MENU_MODIFIERS) {
        ctx.menu_mask_sent = false;
    }
}

/// Réconcilie l'état des modificateurs depuis la boucle de messages du fil du hook (utilisé au
/// changement de session et à la sortie de veille, quand aucun événement d'entrée n'accompagne
/// le changement d'état).
fn reconcile_modifiers_in_context() {
    HOOK_CONTEXT.with(|ctx_cell| {
        if let Some(ctx) = ctx_cell.borrow_mut().as_mut() {
            // Le relâchement d'un modificateur avalé a pu se produire hors de
            // la vue du hook (bureau sécurisé, mise en veille). Plus rien ne garantit
            // qu'il est encore maintenu, donc on ne se fie ici qu'au système.
            ctx.swallowed_modifiers = Modifiers::empty();
            reconcile_modifiers(ctx);
        }
    });
}

/// Wndproc de la fenêtre de surveillance. (DefWindowProcW de la crate `windows` est
/// une enveloppe Rust générique, donc elle ne peut pas servir directement de lpfnWndProc.)
///
/// Gère les deux modes de livraison avec la boucle de vidange : la boucle de vidange
/// couvre la livraison postée de WM_WTSSESSION_CHANGE (ce que fait Windows 11 26200,
/// vérifié en direct), tandis que cette voie couvre les versions qui le livrent par
/// SendMessage, qui contourne la file de messages, ainsi que WM_POWERBROADCAST,
/// documenté comme toujours envoyé. Le double traitement sur la voie postée est
/// sans danger : la seconde réconciliation ne trouve rien de périmé, et les demandes de
/// réinstallation se regroupent dans REINSTALL_REQUESTED. La réinstallation elle-même
/// reste dans la boucle de messages, qui possède les handles des hooks ; cette wndproc ne fait
/// que la demander.
unsafe extern "system" fn watcher_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_WTSSESSION_CHANGE => match wparam.0 {
            WTS_SESSION_LOCK => reconcile_modifiers_in_context(),
            WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => {
                reconcile_modifiers_in_context();
                REINSTALL_REQUESTED.with(|flag| flag.set(true));
            }
            _ => {}
        },
        // Sortie de veille ou d'hibernation : Windows peut retirer en silence les hooks LL
        // pendant une mise en veille (ticket amont #1620), et les relâchements d'avant la
        // veille sont perdus depuis longtemps : on réarme les hooks et on réconcilie.
        WM_POWERBROADCAST => {
            if matches!(wparam.0, PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC) {
                reconcile_modifiers_in_context();
                REINSTALL_REQUESTED.with(|flag| flag.set(true));
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Crée une fenêtre de premier niveau cachée qui surveille les changements de session WTS et
/// les diffusions d'alimentation (veille et reprise). Premier niveau et non message-only, c'est
/// essentiel : les messages diffusés comme WM_POWERBROADCAST ne sont jamais livrés
/// aux fenêtres message-only. Sans WS_VISIBLE, elle n'apparaît ni dans la barre des tâches ni
/// dans Alt+Tab. WM_WTSSESSION_CHANGE lui est posté et retiré de la
/// file par `drain_thread_messages` (vérifié en direct : verrouillage 0x7 et déverrouillage 0x8
/// arrivent tous deux) ; WM_POWERBROADCAST est envoyé et aboutit dans `watcher_wndproc`.
///
/// Renvoie None en cas d'échec. Non fatal : les hooks fonctionnent encore, et les modificateurs
/// périmés sont quand même corrigés plus tard par `reconcile_modifiers`, au prochain événement clavier.
unsafe fn create_watcher_window() -> Option<HWND> {
    let class_name: Vec<u16> = "VoiceKeysSystemWatcher\0".encode_utf16().collect();
    let wnd_class = WNDCLASSW {
        lpfnWndProc: Some(watcher_wndproc),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    // Peut échouer avec ERROR_CLASS_ALREADY_EXISTS (par exemple un second écouteur dans le
    // même processus) ; CreateWindowExW ci-dessous réussit quand même avec la
    // classe existante, donc le résultat est volontairement ignoré.
    RegisterClassW(&wnd_class);

    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        PCWSTR(class_name.as_ptr()),
        PCWSTR::null(),
        WINDOW_STYLE::default(),
        0,
        0,
        0,
        0,
        None,
        None,
        None,
        None,
    )
    .ok()?;

    if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION).is_err() {
        let _ = DestroyWindow(hwnd);
        return None;
    }

    Some(hwnd)
}

/// Nettoie la fenêtre de surveillance. Doit tourner sur le fil qui l'a créée.
unsafe fn destroy_watcher_window(hwnd: HWND) {
    let _ = WTSUnRegisterSessionNotification(hwnd);
    let _ = DestroyWindow(hwnd);
}

/// Réinstalle les hooks bas niveau, par précaution : Windows retire en silence un hook LL
/// dont le rappel dépasse son délai imparti, et une session éloignée du
/// bureau interactif ou un cycle veille/reprise est un moment fréquent pour que cela
/// se produise (ticket amont #1620). (Le verrouillage et le déverrouillage n'invalident PAS en soi
/// les hooks : ils y ont survécu lors des tests en direct.)
///
/// Les remplaçants sont installés avant le retrait des anciens hooks, donc un
/// échec ne nous laisse jamais sans hook. Aucun message n'est traité entre l'installation
/// et le retrait, donc aucun événement n'est livré deux fois.
unsafe fn reinstall_hooks(kb_hook: &mut HHOOK, mouse_hook: &mut HHOOK) -> bool {
    let new_kb = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0) {
        Ok(h) => h,
        Err(_) => return false,
    };
    let new_mouse = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0) {
        Ok(h) => h,
        Err(_) => {
            let _ = UnhookWindowsHookEx(new_kb);
            return false;
        }
    };
    let _ = UnhookWindowsHookEx(*kb_hook);
    let _ = UnhookWindowsHookEx(*mouse_hook);
    *kb_hook = new_kb;
    *mouse_hook = new_mouse;
    true
}

/// État interne de l'écouteur renvoyé à KeyboardListener
pub(crate) struct WindowsListenerState {
    pub event_receiver: mpsc::Receiver<KeyEvent>,
    pub thread_handle: Option<JoinHandle<()>>,
    pub running: Arc<AtomicBool>,
    pub blocking_hotkeys: Option<BlockingHotkeys>,
}

/// Lance un écouteur Windows à hook clavier bas niveau
pub(crate) fn spawn(blocking_hotkeys: Option<BlockingHotkeys>) -> Result<WindowsListenerState> {
    let (tx, rx) = mpsc::channel();
    let running = Arc::new(AtomicBool::new(true));
    let thread_running = Arc::clone(&running);
    let thread_blocking = blocking_hotkeys.clone();

    let handle = thread::spawn(move || {
        // Voice patch : Windows laisse passer un événement (et ouvre le menu
        // Démarrer sur un relâchement isolé de Win) quand un hook bas niveau répond en retard,
        // ce qui arrive sur une machine chargée. Ce fil ne fait que répondre aux appels
        // du hook, donc il tourne à la priorité maximale pour répondre à temps.
        // SAFETY: le pseudo-handle du fil courant n'a pas besoin d'être fermé.
        unsafe {
            let _ = windows::Win32::System::Threading::SetThreadPriority(
                windows::Win32::System::Threading::GetCurrentThread(),
                windows::Win32::System::Threading::THREAD_PRIORITY_TIME_CRITICAL,
            );
        }
        // Initialise le contexte local au fil du hook
        HOOK_CONTEXT.with(|ctx| {
            *ctx.borrow_mut() = Some(HookContext {
                event_sender: tx,
                current_modifiers: Modifiers::empty(),
                blocking_hotkeys: thread_blocking,
                altgr_phantom_ctrl: false,
                menu_mask_sent: false,
                swallowed_modifiers: Modifiers::empty(),
                blocked_releases: Modifiers::empty(),
                release_check_at: None,
            });
        });

        // Installe le hook clavier bas niveau
        let kb_hook =
            unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0) };

        let mut kb_hook = match kb_hook {
            Ok(h) => h,
            Err(e) => {
                eprintln!("Failed to install keyboard hook: {:?}", e);
                return;
            }
        };

        // Voice patch : le hook clavier alimente désormais le suivi du texte tapé.
        crate::typed::start_tracking();

        // Installe le hook souris bas niveau
        let mouse_hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0) };

        let mut mouse_hook = match mouse_hook {
            Ok(h) => h,
            Err(e) => {
                eprintln!("Failed to install mouse hook: {:?}", e);
                // Retire le hook clavier avant de rendre la main
                unsafe {
                    let _ = UnhookWindowsHookEx(kb_hook);
                }
                return;
            }
        };

        // Surveille les changements de session (verrouillage et déverrouillage par Win+L, connexion RDP)
        // ainsi que la veille et la reprise : le bureau sécurisé avale les relâchements de touches, donc
        // l'état des modificateurs doit être réconcilié au retour de la session, et
        // Windows peut retirer en silence les hooks LL pendant une veille, donc ils sont
        // réarmés à la reprise.
        let watcher_hwnd = unsafe { create_watcher_window() };

        // Boucle de messages : indispensable au fonctionnement des hooks bas niveau.
        // Garde le délai court pour que l'arrêt par interrogation se comporte comme avant.
        let mut msg = MSG::default();
        loop {
            // Vérifie s'il faut s'arrêter
            if !thread_running.load(Ordering::SeqCst) {
                break;
            }

            // Traite tous les messages en attente
            let outcome = drain_thread_messages(&mut msg);
            if outcome.quit {
                break;
            }
            if outcome.reconcile {
                reconcile_modifiers_in_context();
            }
            // La wndproc demande les réinstallations pour les messages qui arrivent par
            // SendMessage (distribués dans PeekMessageW, jamais vus par la
            // boucle de vidange) : WM_POWERBROADCAST toujours, WM_WTSSESSION_CHANGE
            // sur les versions qui l'envoient au lieu de le poster.
            if outcome.reinstall_hooks || take_reinstall_request() {
                unsafe {
                    if reinstall_hooks(&mut kb_hook, &mut mouse_hook) {
                        // Quelques lignes au plus par déverrouillage ou reprise, et cela rend
                        // le réarmement observable sur le terrain.
                        eprintln!("voice-keys: re-armed hooks after session/power change");
                    } else {
                        // Garde les anciens hooks : en général ils marchent encore (la
                        // réinstallation est un durcissement préventif, pas une réparation).
                        eprintln!(
                            "voice-keys: failed to re-install hooks after session/power change"
                        );
                    }
                }
            }

            repair_blocked_releases();

            // Attend des messages ou le délai : contrairement à thread::sleep, revient
            // dès qu'un message arrive, donc les rappels du hook ne sont jamais retardés.
            wait_for_message_or_timeout(HOOK_LOOP_TIMEOUT_MS);
        }

        // Nettoie la fenêtre de surveillance, puis les hooks
        if let Some(hwnd) = watcher_hwnd {
            unsafe {
                destroy_watcher_window(hwnd);
            }
        }
        unsafe {
            let _ = UnhookWindowsHookEx(kb_hook);
            let _ = UnhookWindowsHookEx(mouse_hook);
        }

        // Efface l'état local au fil
        HOOK_CONTEXT.with(|ctx| {
            *ctx.borrow_mut() = None;
        });
    });

    Ok(WindowsListenerState {
        event_receiver: rx,
        thread_handle: Some(handle),
        running,
        blocking_hotkeys,
    })
}

/// Voice patch : le marqueur qu'enigo pose sur les événements qu'il envoie
/// (`enigo::EVENT_MARKER`) : le collage de l'application n'est pas de la frappe.
const ENIGO_EVENT_MARKER: usize = 100;

/// Voice patch : la fenêtre au premier plan, en simple valeur à comparer.
fn foreground_window() -> isize {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: aucun argument ; seule la valeur du handle est conservée.
    unsafe { GetForegroundWindow() }.0 as isize
}

/// Voice patch : ce qu'un appui de touche fait au texte autour du curseur.
fn typed_effect(vk: u16, scan: u32, modifiers: Modifiers) -> crate::typed::Typing {
    use crate::typed::Typing;
    /// Un caractère envoyé en Unicode (claviers visuels, outils de saisie).
    const VK_PACKET: u16 = 0xE7;
    if vk == VK_PACKET {
        return u16::try_from(scan)
            .ok()
            .and_then(|unit| char::decode_utf16([unit]).next()?.ok())
            .map_or(Typing::Unchanged, Typing::Char);
    }
    // Un raccourci (Ctrl, Win ou Alt gauche ; AltGr se lit comme Alt droit
    // seul) peut changer le texte de n'importe quelle façon.
    if modifiers.intersects(Modifiers::CTRL | Modifiers::CMD | Modifiers::OPT_LEFT) {
        return Typing::Moved;
    }
    match vk {
        0x08 => return Typing::Backspace,
        0x09 => return Typing::Char('\t'),
        0x0D => return Typing::Char('\n'),
        // Avec Shift, les flèches sélectionnent : la frappe remplace alors la sélection.
        0x25 if !modifiers.intersects(Modifiers::SHIFT) => return Typing::Left,
        0x27 if !modifiers.intersects(Modifiers::SHIFT) => return Typing::Right,
        0x2E => return Typing::Delete,
        // Page précédente, Page suivante, Fin, Début, Haut, Bas et flèches avec sélection.
        0x21..=0x28 => return Typing::Moved,
        _ => {}
    }
    // SAFETY: appels Win32 simples sur des tampons qui appartiennent à cette fonction.
    match unsafe { char_of_key(vk, scan, modifiers) } {
        Some(c) if !c.is_control() => Typing::Char(c),
        _ => Typing::Unchanged,
    }
}

/// Voice patch : le caractère qu'une touche tape avec la disposition de clavier de la
/// fenêtre au premier plan (« ( » sur la touche 5 en AZERTY), sans toucher à l'état
/// des touches mortes de quiconque (`ToUnicodeEx` drapeau 4, Windows 10 1607 et suivants).
unsafe fn char_of_key(vk: u16, scan: u32, modifiers: Modifiers) -> Option<char> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, GetKeyboardLayout, ToUnicodeEx,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    const DOWN: u8 = 0x80;
    let mut state = [0u8; 256];
    if modifiers.intersects(Modifiers::SHIFT) {
        state[0x10] = DOWN;
    }
    if modifiers.intersects(Modifiers::OPT_RIGHT) {
        // Pour les tables de disposition, AltGr vaut Ctrl+Alt.
        state[0x11] = DOWN;
        state[0x12] = DOWN;
        state[0xA2] = DOWN;
        state[0xA5] = DOWN;
    }
    if GetKeyState(0x14) & 1 != 0 {
        state[0x14] = 1;
    }
    let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
    let layout = GetKeyboardLayout(thread);
    let mut buffer = [0u16; 8];
    let written = ToUnicodeEx(u32::from(vk), scan, &state, &mut buffer, 4, layout);
    let written = usize::try_from(written).ok().filter(|n| *n > 0)?;
    char::decode_utf16(buffer.get(..written)?.iter().copied())
        .filter_map(std::result::Result::ok)
        .last()
}

/// Rappel du hook clavier bas niveau
///
/// Windows appelle cette fonction pour chaque événement clavier du système.
/// Elle doit rendre la main vite pour ne pas retarder la saisie.
unsafe extern "system" fn keyboard_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Si code < 0, il faut passer au hook suivant sans traiter l'événement
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let mut should_block = false;
    let mut needs_mask = false;
    let mut release_after_mask: Option<(u16, bool)> = None;

    // Traite l'événement clavier
    HOOK_CONTEXT.with(|ctx_cell| {
        let mut ctx_ref = ctx_cell.borrow_mut();
        if let Some(ctx) = ctx_ref.as_mut() {
            // Extrait les informations de touche de KBDLLHOOKSTRUCT
            let kb_struct = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let vk_code = kb_struct.vkCode as u16;
            let scan_code = kb_struct.scanCode;
            let is_extended = (kb_struct.flags.0 & LLKHF_EXTENDED.0) != 0;

            let is_key_down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);

            // Notre propre masque de menu injecté : on le laisse passer tel quel. Il
            // n'existe que pour le shell et ne doit ni mettre à jour
            // l'état des modificateurs, ni déclencher la réconciliation, ni être émis.
            // Voice patch : de même pour le relâchement de Win/Alt renvoyé après un masque
            // (voir `release_after_mask` plus bas), déjà pris en compte.
            if kb_struct.dwExtraInfo == MENU_MASK_EXTRA_INFO {
                return;
            }

            // Sur les dispositions à AltGr, Windows synthétise un appui et un relâchement de Ctrl gauche
            // autour de chaque événement Alt droit (capturé en direct sur une disposition UK :
            // horodatages identiques, scancode 0x21D). On l'écarte entièrement, sans
            // mise à jour des modificateurs ni émission, pour qu'AltGr+touche se lise comme OptRight
            // seul. L'événement descend quand même la chaîne des hooks.
            if is_altgr_phantom_ctrl(vk_code, scan_code) {
                ctx.altgr_phantom_ctrl = is_key_down;
                return;
            }

            // Vérifie s'il s'agit d'une touche de modificateur
            if let Some(modifier) = vk_to_modifier(vk_code) {
                let prev_modifiers = ctx.current_modifiers;

                // Met à jour l'état des modificateurs
                if is_key_down {
                    ctx.current_modifiers |= modifier;
                } else {
                    ctx.current_modifiers &= !modifier;
                }

                // Des modificateurs inchangés signifient une répétition automatique (ou un relâchement
                // déjà pris en compte) : rien à décider et rien à
                // émettre.
                let changed = ctx.current_modifiers != prev_modifiers;

                // Un appui qui complète un raccourci de modificateurs seuls est bloqué,
                // tout comme ses répétitions automatiques et son relâchement. Un relâchement n'est
                // bloqué que dans ce cas : l'application doit voir le relâchement de chaque
                // appui qu'elle a vu, sinon le modificateur reste enfoncé dans tout le système.
                let completes_hotkey = is_key_down
                    && changed
                    && should_block_hotkey(&ctx.blocking_hotkeys, ctx.current_modifiers, None);
                should_block = swallow_modifier_event(
                    &mut ctx.swallowed_modifiers,
                    modifier,
                    is_key_down,
                    completes_hotkey,
                );

                // Voice patch : un Win/Alt qui a atteint le shell (enfoncé
                // avant le reste du raccourci) se répète tant qu'il est maintenu, et
                // une répétition après le masque peut réarmer le menu. Quand une telle
                // touche remonte après le déclenchement d'un raccourci pendant ce maintien, on retient
                // le relâchement et on le renvoie juste derrière un nouveau masque, pour que
                // le masque soit la dernière chose que le shell voit avant lui.
                if !is_key_down
                    && changed
                    && !should_block
                    && ctx.menu_mask_sent
                    && modifier.intersects(MENU_MODIFIERS)
                {
                    should_block = true;
                    release_after_mask = Some((vk_code, is_extended));
                }

                // Voice patch : un relâchement bloqué doit quand même finir par atteindre
                // le système, sinon la touche y reste enfoncée (voir `repair_blocked_releases`).
                if !is_key_down && changed && should_block {
                    ctx.blocked_releases |= modifier;
                    ctx.release_check_at = Some(Instant::now() + BLOCKED_RELEASE_CHECK_DELAY);
                }

                if changed {
                    // Un appui de modificateur bloqué (le Shift d'un raccourci de modificateurs
                    // seuls Win+Shift) est aussi invisible pour le shell qu'une
                    // touche ordinaire bloquée, donc il lui faut le même masque.
                    if needs_menu_mask(should_block, ctx.current_modifiers, ctx.menu_mask_sent) {
                        ctx.menu_mask_sent = true;
                        needs_mask = true;
                    }

                    let _ = ctx.event_sender.send(KeyEvent {
                        modifiers: ctx.current_modifiers,
                        key: None,
                        is_key_down,
                        changed_modifier: Some(modifier),
                    });
                }

                // Le maintien se termine dès qu'aucun modificateur Win/Alt n'est plus maintenu ; le
                // maintien suivant reçoit un nouveau masque.
                if !ctx.current_modifiers.intersects(MENU_MODIFIERS) {
                    ctx.menu_mask_sent = false;
                }
            } else {
                // Touche hors modificateur : réconcilie d'abord les modificateurs suivis avec le
                // clavier physique, pour qu'un relâchement manqué pendant un passage au bureau
                // sécurisé ne puisse pas coller un modificateur sur cet événement.
                // (Pas fait pour les événements de modificateur : dans un hook bas niveau,
                // l'état asynchrone des touches n'inclut pas encore le changement en cours,
                // donc réconcilier à cet endroit contredirait la logique de bascule ci-dessus.)
                reconcile_modifiers(ctx);

                // Voice patch : ce que cette touche laisse avant le curseur, sauf
                // pour les touches que l'application envoie elle-même par enigo.
                if is_key_down && kb_struct.dwExtraInfo != ENIGO_EVENT_MARKER {
                    crate::typed::note(
                        typed_effect(vk_code, scan_code, ctx.current_modifiers),
                        foreground_window(),
                    );
                }

                if let Some(key) = map_key(vk_code, scan_code, is_extended) {
                    // Événement de touche ordinaire
                    should_block = should_block_hotkey(
                        &ctx.blocking_hotkeys,
                        ctx.current_modifiers,
                        Some(key),
                    );

                    // Le shell ne peut plus voir la touche qu'on s'apprête à
                    // avaler ; sans substitut, relâcher Win/Alt se lirait
                    // comme un appui isolé et ouvrirait le menu Démarrer (ticket amont #917).
                    if needs_menu_mask(should_block, ctx.current_modifiers, ctx.menu_mask_sent) {
                        ctx.menu_mask_sent = true;
                        needs_mask = true;
                    }

                    let _ = ctx.event_sender.send(KeyEvent {
                        modifiers: ctx.current_modifiers,
                        key: Some(key),
                        is_key_down,
                        changed_modifier: None,
                    });
                }
            }
        }
    });

    // Hors de l'emprunt de HOOK_CONTEXT : les événements injectés repassent dans ce
    // hook (où le marqueur dwExtraInfo les laisse passer directement).
    if needs_mask {
        send_menu_mask();
    }
    if let Some((vk, extended)) = release_after_mask {
        send_mask_then_release(vk, extended);
    }

    if should_block {
        // Renvoie une valeur non nulle pour bloquer la propagation de l'événement
        LRESULT(1)
    } else {
        // Passe au hook suivant de la chaîne
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// Rappel du hook souris bas niveau
///
/// Windows appelle cette fonction pour chaque événement souris du système.
unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Si code < 0, il faut passer au hook suivant sans traiter l'événement
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    // Seules les transitions de bouton comptent ; on sort tôt pour les déplacements et la molette,
    // pour que le chemin critique n'accède pas à l'état.
    if !matches!(
        wparam.0 as u32,
        WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_MBUTTONDOWN
            | WM_MBUTTONUP
            | WM_XBUTTONDOWN
            | WM_XBUTTONUP
    ) {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let mut should_block = false;
    let mut needs_mask = false;

    // Traite l'événement souris
    HOOK_CONTEXT.with(|ctx_cell| {
        let mut ctx_ref = ctx_cell.borrow_mut();
        if let Some(ctx) = ctx_ref.as_mut() {
            let mouse_struct = &*(lparam.0 as *const MSLLHOOKSTRUCT);

            // Des modificateurs périmés ne doivent ni conditionner le signalement des boutons (ni décorer
            // l'événement), donc on réconcilie avant de les lire.
            reconcile_modifiers(ctx);

            // Ne signale les clics gauche et droit que si des modificateurs sont maintenus (pour éviter le bruit)
            let has_modifiers = !ctx.current_modifiers.is_empty();

            // Voice patch : un clic déplace le curseur, donc ce qui a été tapé
            // avant ne dit plus ce qui précède le curseur.
            if matches!(
                wparam.0 as u32,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
            ) {
                crate::typed::note(crate::typed::Typing::Moved, foreground_window());
            }

            let (key, is_down) = match wparam.0 as u32 {
                WM_LBUTTONDOWN if has_modifiers => (Some(Key::MouseLeft), true),
                WM_LBUTTONUP if has_modifiers => (Some(Key::MouseLeft), false),
                WM_RBUTTONDOWN if has_modifiers => (Some(Key::MouseRight), true),
                WM_RBUTTONUP if has_modifiers => (Some(Key::MouseRight), false),
                // Boutons du milieu et X toujours signalés
                WM_MBUTTONDOWN => (Some(Key::MouseMiddle), true),
                WM_MBUTTONUP => (Some(Key::MouseMiddle), false),
                WM_XBUTTONDOWN => {
                    // Le mot de poids fort de mouseData indique quel bouton X (1 ou 2)
                    let xbutton = (mouse_struct.mouseData >> 16) & 0xFFFF;
                    let key = if xbutton == 1 {
                        Some(Key::MouseX1)
                    } else if xbutton == 2 {
                        Some(Key::MouseX2)
                    } else {
                        None
                    };
                    (key, true)
                }
                WM_XBUTTONUP => {
                    let xbutton = (mouse_struct.mouseData >> 16) & 0xFFFF;
                    let key = if xbutton == 1 {
                        Some(Key::MouseX1)
                    } else if xbutton == 2 {
                        Some(Key::MouseX2)
                    } else {
                        None
                    };
                    (key, false)
                }
                _ => (None, false),
            };

            if let Some(key) = key {
                should_block =
                    should_block_hotkey(&ctx.blocking_hotkeys, ctx.current_modifiers, Some(key));

                // Un Win/Alt+clic bloqué cache le clic au shell
                // comme une touche bloquée, donc le maintien a besoin du même masque.
                if needs_menu_mask(should_block, ctx.current_modifiers, ctx.menu_mask_sent) {
                    ctx.menu_mask_sent = true;
                    needs_mask = true;
                }

                let _ = ctx.event_sender.send(KeyEvent {
                    modifiers: ctx.current_modifiers,
                    key: Some(key),
                    is_key_down: is_down,
                    changed_modifier: None,
                });
            }
        }
    });

    if needs_mask {
        send_menu_mask();
    }

    if should_block {
        // Renvoie une valeur non nulle pour bloquer la propagation de l'événement
        LRESULT(1)
    } else {
        // Passe au hook suivant de la chaîne
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// Indique si le blocage de cet événement doit s'accompagner d'une injection de masque de menu :
/// un vrai événement est avalé pendant qu'un modificateur Win/Alt est maintenu, et le
/// maintien en cours n'a pas encore été masqué. Les relâchements aussi ont besoin du masque : une
/// touche enfoncée *avant* le modificateur et relâchée pendant le maintien voit son relâchement
/// bloqué, mais son appui est passé au shell avant le début du maintien, donc il
/// n'a jamais désarmé l'heuristique de menu (vérifié en direct : sans le masque au relâchement,
/// F20↓ Win↓ F20↑ Win↑ avec Win+F20 bloqué ouvre Démarrer). `already_sent`
/// évite les doublons dus à la répétition automatique, aux relâchements et aux événements suivants d'un même maintien.
fn needs_menu_mask(should_block: bool, modifiers: Modifiers, already_sent: bool) -> bool {
    should_block && !already_sent && modifiers.intersects(MENU_MODIFIERS)
}

/// Injecte un appui et un relâchement de la touche de masque de menu par SendInput. Doit être appelée
/// hors de l'emprunt de HOOK_CONTEXT, car les événements injectés repassent dans le
/// hook clavier au prochain traitement des messages de ce fil.
fn send_menu_mask() {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(MENU_MASK_VK),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MENU_MASK_EXTRA_INFO,
            },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        // Rare (par exemple filtrage UIPI) ; le prix est le comportement d'avant le masque :
        // le shell peut ouvrir son menu au relâchement du modificateur.
        eprintln!("voice-keys: menu mask injection failed");
    }
}

/// Voice patch : le masque de menu, puis le relâchement de `vk` (une touche Win ou Alt
/// dont le vrai relâchement a été bloqué), en une seule injection pour que rien ne s'intercale
/// entre les deux. Les deux portent le marqueur, donc le hook les laisse passer.
fn send_mask_then_release(vk: u16, extended: bool) {
    let key = |vk: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MENU_MASK_EXTRA_INFO,
            },
        },
    };
    let release_flags = if extended {
        KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY
    } else {
        KEYEVENTF_KEYUP
    };
    let inputs = [
        key(MENU_MASK_VK, KEYBD_EVENT_FLAGS(0)),
        key(MENU_MASK_VK, KEYEVENTF_KEYUP),
        key(vk, release_flags),
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        eprintln!("voice-keys: menu mask before release failed");
    }
}

/// Voice patch : touches de modificateur à code étendu (préfixe E0 du scancode).
fn is_extended_modifier(vk: VIRTUAL_KEY) -> bool {
    matches!(vk, VK_LWIN | VK_RWIN | VK_RCONTROL | VK_RMENU)
}

/// Voice patch : vérifie, une fois le délai passé, que chaque relâchement de modificateur
/// bloqué par le hook a bien atteint le système, et relâche sinon la touche (derrière un
/// masque, pour que le relâchement de Win n'ouvre pas le menu Démarrer). Appelée par la
/// boucle de messages, hors de tout rappel du hook. Les relâchements injectés portent le
/// marqueur du masque, donc le hook les laisse passer sans les compter.
fn repair_blocked_releases() {
    let stuck = HOOK_CONTEXT.with(|ctx_cell| {
        let mut ctx_ref = ctx_cell.borrow_mut();
        let ctx = ctx_ref.as_mut()?;
        if Instant::now() < ctx.release_check_at? {
            return None;
        }
        ctx.release_check_at = None;
        let blocked = std::mem::replace(&mut ctx.blocked_releases, Modifiers::empty());
        Some(stuck_after_blocked_release(
            blocked,
            ctx.current_modifiers,
            physical_modifiers(),
        ))
    });
    let Some(stuck) = stuck else { return };
    for (vk, modifier) in MODIFIER_KEYS {
        if stuck.contains(modifier) {
            send_mask_then_release(vk.0, is_extended_modifier(vk));
            eprintln!("voice-keys: released a modifier left stuck after a blocked release");
        }
    }
}

/// Vérifie si une combinaison de raccourci doit être bloquée
fn should_block_hotkey(
    blocking_hotkeys: &Option<BlockingHotkeys>,
    modifiers: Modifiers,
    key: Option<Key>,
) -> bool {
    if let Some(ref hotkeys) = blocking_hotkeys {
        if let Ok(set) = hotkeys.lock() {
            return set
                .iter()
                .any(|h| h.modifiers.matches(modifiers) && h.key == key);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::PostQuitMessage;

    fn clear_message_queue() {
        let mut msg = MSG::default();
        unsafe { while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {} }
    }

    #[test]
    fn wait_times_out_when_no_messages() {
        clear_message_queue();
        let start = Instant::now();
        wait_for_message_or_timeout(20);
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(8),
            "expected wait to block close to timeout, elapsed={elapsed:?}"
        );
        clear_message_queue();
    }

    #[test]
    fn wait_returns_immediately_when_message_is_pending() {
        clear_message_queue();
        unsafe {
            PostQuitMessage(0);
        }
        let start = Instant::now();
        wait_for_message_or_timeout(200);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(100),
            "expected pending message to wake wait early, elapsed={elapsed:?}"
        );
        clear_message_queue();
    }

    #[test]
    fn drain_messages_stops_on_wm_quit() {
        clear_message_queue();
        unsafe {
            PostQuitMessage(0);
        }
        let mut msg = MSG::default();
        assert!(drain_thread_messages(&mut msg).quit);
        clear_message_queue();
    }

    #[test]
    fn should_block_registered_mouse_hotkey() {
        use crate::types::Hotkey;
        let mut hotkeys = std::collections::HashSet::new();
        hotkeys.insert(Hotkey::new(Modifiers::empty(), Key::MouseX1).unwrap());
        let blocking_hotkeys = Some(std::sync::Arc::new(std::sync::Mutex::new(hotkeys)));

        assert!(should_block_hotkey(
            &blocking_hotkeys,
            Modifiers::empty(),
            Some(Key::MouseX1)
        ));
        assert!(!should_block_hotkey(
            &blocking_hotkeys,
            Modifiers::empty(),
            Some(Key::MouseX2)
        ));
    }

    fn post_thread_message(message: u32, wparam: usize) {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
        unsafe {
            PostThreadMessageW(GetCurrentThreadId(), message, WPARAM(wparam), LPARAM(0)).unwrap();
        }
    }

    #[test]
    fn drain_reports_session_unlock_with_reinstall() {
        clear_message_queue();
        post_thread_message(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK);
        let mut msg = MSG::default();
        let outcome = drain_thread_messages(&mut msg);
        assert!(outcome.reconcile);
        assert!(outcome.reinstall_hooks);
        assert!(!outcome.quit);
        clear_message_queue();
    }

    #[test]
    fn drain_reports_session_lock_without_reinstall() {
        clear_message_queue();
        post_thread_message(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
        let mut msg = MSG::default();
        let outcome = drain_thread_messages(&mut msg);
        assert!(outcome.reconcile);
        assert!(!outcome.reinstall_hooks);
        clear_message_queue();
    }

    #[test]
    fn drain_ignores_unrelated_session_events() {
        clear_message_queue();
        // WTS_SESSION_LOGOFF (0x6) n'est pas un état auquel on réagit.
        post_thread_message(WM_WTSSESSION_CHANGE, 0x6);
        let mut msg = MSG::default();
        let outcome = drain_thread_messages(&mut msg);
        assert!(!outcome.reconcile);
        assert!(!outcome.reinstall_hooks);
        clear_message_queue();
    }

    #[test]
    fn drain_reports_resume_with_reinstall() {
        clear_message_queue();
        post_thread_message(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC);
        let mut msg = MSG::default();
        let outcome = drain_thread_messages(&mut msg);
        assert!(outcome.reconcile);
        assert!(outcome.reinstall_hooks);
        assert!(!outcome.quit);
        clear_message_queue();
    }

    #[test]
    fn drain_ignores_non_resume_power_events() {
        clear_message_queue();
        // PBT_APMSUSPEND (0x4) : rien à réarmer pendant la mise en veille.
        post_thread_message(WM_POWERBROADCAST, 0x4);
        let mut msg = MSG::default();
        let outcome = drain_thread_messages(&mut msg);
        assert!(!outcome.reconcile);
        assert!(!outcome.reinstall_hooks);
        clear_message_queue();
    }

    /// Pilote la wndproc directement, comme le ferait une livraison par SendMessage. Un HWND nul
    /// convient : DefWindowProcW ignore les messages des fenêtres qu'elle ne sait pas résoudre,
    /// et notre traitement ne touche jamais au handle.
    fn send_to_wndproc(msg: u32, wparam: usize) {
        unsafe {
            watcher_wndproc(HWND::default(), msg, WPARAM(wparam), LPARAM(0));
        }
    }

    #[test]
    fn wndproc_requests_reinstall_on_resume() {
        let _ = take_reinstall_request();
        send_to_wndproc(WM_POWERBROADCAST, PBT_APMRESUMESUSPEND);
        assert!(take_reinstall_request());
        // L'appel à take consomme la demande.
        assert!(!take_reinstall_request());
    }

    #[test]
    fn wndproc_requests_reinstall_on_session_unlock() {
        let _ = take_reinstall_request();
        send_to_wndproc(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK);
        assert!(take_reinstall_request());
    }

    #[test]
    fn wndproc_does_not_request_reinstall_on_lock_or_suspend() {
        let _ = take_reinstall_request();
        send_to_wndproc(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
        send_to_wndproc(WM_POWERBROADCAST, 0x4); // PBT_APMSUSPEND
        assert!(!take_reinstall_request());
    }

    // stale_modifiers et release_events eux-mêmes sont testés dans
    // crate::platform::state, où ils se trouvent désormais.

    #[test]
    fn adoption_picks_up_missed_presses() {
        let adopt = adoptable_modifiers(
            Modifiers::CTRL_LEFT,
            Modifiers::CTRL_LEFT | Modifiers::SHIFT_LEFT,
            false,
        );
        assert_eq!(adopt, Modifiers::SHIFT_LEFT);
    }

    #[test]
    fn adoption_skips_ctrl_left_while_altgr_phantom_held() {
        // AltGr maintenu : GetAsyncKeyState signale LCtrl+RAlt enfoncés, mais seul
        // OptRight reflète un appui de l'utilisateur. CTRL_LEFT ne doit pas être adopté.
        let adopt = adoptable_modifiers(
            Modifiers::OPT_RIGHT,
            Modifiers::CTRL_LEFT | Modifiers::OPT_RIGHT,
            true,
        );
        assert_eq!(adopt, Modifiers::empty());
    }

    #[test]
    fn adoption_keeps_other_modifiers_while_altgr_phantom_held() {
        // Un Shift réellement maintenu, manqué pendant un passage au bureau sécurisé,
        // est quand même adopté pendant que le drapeau fantôme est levé.
        let adopt = adoptable_modifiers(
            Modifiers::OPT_RIGHT,
            Modifiers::CTRL_LEFT | Modifiers::OPT_RIGHT | Modifiers::SHIFT_LEFT,
            true,
        );
        assert_eq!(adopt, Modifiers::SHIFT_LEFT);
    }

    #[test]
    fn menu_mask_fires_for_blocked_key_under_win() {
        assert!(needs_menu_mask(true, Modifiers::CMD_LEFT, false));
    }

    #[test]
    fn menu_mask_fires_under_alt() {
        // Alt a l'heuristique sœur : un appui isolé sur Alt donne le focus à la barre de menus.
        assert!(needs_menu_mask(
            true,
            Modifiers::OPT_LEFT | Modifiers::SHIFT_LEFT,
            false
        ));
    }

    #[test]
    fn menu_mask_only_when_blocking() {
        assert!(!needs_menu_mask(false, Modifiers::CMD_LEFT, false));
    }

    #[test]
    fn menu_mask_once_per_hold() {
        // Couvre la répétition automatique et le relâchement d'un appui déjà masqué.
        assert!(!needs_menu_mask(true, Modifiers::CMD_LEFT, true));
    }

    #[test]
    fn menu_mask_not_for_ctrl_shift_combos() {
        // Les relâchements de Ctrl/Shift ne déclenchent aucun menu du shell ; pas besoin de masque.
        assert!(!needs_menu_mask(
            true,
            Modifiers::CTRL_LEFT | Modifiers::SHIFT_LEFT,
            false
        ));
    }

    #[test]
    fn menu_mask_vk_is_inert_to_our_own_mapping() {
        // Essentiel : le masque injecté doit traverser le hook pour
        // atteindre le shell. Le marqueur dwExtraInfo le garantit pour nos
        // propres injections ; ce test fige la propriété de repli selon laquelle le VK ne correspond
        // à rien, donc même un appui vkE8 sans marqueur reste sans effet.
        assert!(vk_to_modifier(MENU_MASK_VK).is_none());
        assert!(map_key(MENU_MASK_VK, 0, false).is_none());
    }

    #[test]
    fn reconcile_clears_mask_flag_when_hold_ends_off_desktop() {
        // Win+L : le relâchement de Win a lieu sur le bureau sécurisé et n'atteint jamais
        // le hook. La réconciliation émet le relâchement périmé et doit aussi
        // effacer le drapeau de masque pour que le maintien suivant ait son propre masque. (Aucune touche
        // n'est physiquement maintenue pendant les tests, donc GetAsyncKeyState signale
        // tout comme relâché et CMD_LEFT se lit comme périmé.)
        let (tx, rx) = mpsc::channel();
        let mut ctx = HookContext {
            event_sender: tx,
            current_modifiers: Modifiers::CMD_LEFT,
            blocking_hotkeys: None,
            altgr_phantom_ctrl: false,
            menu_mask_sent: true,
            swallowed_modifiers: Modifiers::empty(),
            blocked_releases: Modifiers::empty(),
            release_check_at: None,
        };
        reconcile_modifiers(&mut ctx);
        assert_eq!(ctx.current_modifiers, Modifiers::empty());
        assert!(!ctx.menu_mask_sent);
        // Le CMD_LEFT périmé a été effacé par un événement synthétique de relâchement.
        let release = rx.try_recv().expect("expected a synthetic release");
        assert_eq!(release.changed_modifier, Some(Modifiers::CMD_LEFT));
        assert!(!release.is_key_down);
    }

    #[test]
    fn reconcile_keeps_a_swallowed_modifier_held() {
        // ticket amont #2398 : l'Alt d'un raccourci Ctrl+Alt bloqué n'a jamais
        // atteint l'état asynchrone des touches, donc GetAsyncKeyState le signale relâché
        // alors qu'il est maintenu (comme ici, sans touche maintenue pendant les
        // tests). Un clic de souris ou un appui de touche ne doit pas y voir un
        // relâchement manqué.
        let (tx, rx) = mpsc::channel();
        let mut ctx = HookContext {
            event_sender: tx,
            current_modifiers: Modifiers::OPT_LEFT,
            blocking_hotkeys: None,
            altgr_phantom_ctrl: false,
            menu_mask_sent: false,
            swallowed_modifiers: Modifiers::OPT_LEFT,
            blocked_releases: Modifiers::empty(),
            release_check_at: None,
        };
        reconcile_modifiers(&mut ctx);
        assert_eq!(ctx.current_modifiers, Modifiers::OPT_LEFT);
        assert_eq!(ctx.swallowed_modifiers, Modifiers::OPT_LEFT);
        assert!(rx.try_recv().is_err(), "no synthetic release expected");
    }

    #[test]
    fn reconcile_still_releases_a_stale_modifier_beside_a_swallowed_one() {
        // Ctrl est passé et son relâchement a été manqué ; Alt est avalé
        // et encore maintenu. Seul Ctrl est périmé.
        let (tx, rx) = mpsc::channel();
        let mut ctx = HookContext {
            event_sender: tx,
            current_modifiers: Modifiers::CTRL_LEFT | Modifiers::OPT_LEFT,
            blocking_hotkeys: None,
            altgr_phantom_ctrl: false,
            menu_mask_sent: false,
            swallowed_modifiers: Modifiers::OPT_LEFT,
            blocked_releases: Modifiers::empty(),
            release_check_at: None,
        };
        reconcile_modifiers(&mut ctx);
        assert_eq!(ctx.current_modifiers, Modifiers::OPT_LEFT);
        let release = rx.try_recv().expect("expected a synthetic release");
        assert_eq!(release.changed_modifier, Some(Modifiers::CTRL_LEFT));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn session_reconcile_releases_a_swallowed_modifier() {
        // Verrouillage, déverrouillage, reprise : le relâchement d'un modificateur avalé a pu
        // se perdre avec le bureau, donc il ne doit pas rester maintenu.
        let (tx, rx) = mpsc::channel();
        HOOK_CONTEXT.with(|cell| {
            *cell.borrow_mut() = Some(HookContext {
                event_sender: tx,
                current_modifiers: Modifiers::OPT_LEFT,
                blocking_hotkeys: None,
                altgr_phantom_ctrl: false,
                menu_mask_sent: false,
                swallowed_modifiers: Modifiers::OPT_LEFT,
                blocked_releases: Modifiers::empty(),
                release_check_at: None,
            });
        });
        reconcile_modifiers_in_context();
        let ctx = HOOK_CONTEXT
            .with(|cell| cell.borrow_mut().take())
            .expect("context set above");
        assert_eq!(ctx.current_modifiers, Modifiers::empty());
        assert_eq!(ctx.swallowed_modifiers, Modifiers::empty());
        let release = rx.try_recv().expect("expected a synthetic release");
        assert_eq!(release.changed_modifier, Some(Modifiers::OPT_LEFT));
        assert!(!release.is_key_down);
    }

    #[test]
    fn phantom_flag_never_releases_a_tracked_ctrl() {
        // L'utilisateur maintient vraiment LCtrl, puis AltGr : CTRL_LEFT est suivi par son
        // propre événement et physiquement enfoncé, donc il ne doit être ni périmé ni
        // réadopté.
        let tracked = Modifiers::CTRL_LEFT | Modifiers::OPT_RIGHT;
        let physical = Modifiers::CTRL_LEFT | Modifiers::OPT_RIGHT;
        assert_eq!(stale_modifiers(tracked, physical), Modifiers::empty());
        assert_eq!(
            adoptable_modifiers(tracked, physical, true),
            Modifiers::empty()
        );
    }
}
