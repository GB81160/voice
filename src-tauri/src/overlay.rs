use crate::input;
use crate::notices::Notice;
use crate::settings;
use crate::settings::{OverlayPosition, OverlayStyle};
use crate::voice::{bar, bar_input};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize};

use log::debug;
use tauri::WebviewWindowBuilder;

// Tailles de la fenêtre native de la barre (points logiques). Une seule fenêtre
// sert à tous les états et est redimensionnée dans `show_overlay_state` ; chaque
// taille doit seulement être au moins aussi grande que la carte qu'elle accueille
// (les variables `--ov-*` de RecordingOverlay.css). La carte est ancrée en CSS
// contre le bord de l'écran, donc la hauteur de la fenêtre ne change pas la place
// de la carte : seuls OVERLAY_TOP_OFFSET / OVERLAY_BOTTOM_OFFSET la changent.
// Garde ces valeurs synchronisées avec la géométrie CSS de la carte.
//
// Ces tailles sont en outre multipliées par l'échelle du texte d'accessibilité
// (voir windows_text_scale_factor), que WebView2 applique comme un zoom.
//
// Barre compacte (Minimal / transcription / traitement) : la pastille de 40 de haut
// anime sa largeur de 172 (--ov-rest-w) à 216 (--ov-work-w) et s'étend depuis le
// centre, donc la fenêtre doit contenir l'état le plus large plus une petite marge.
// Les titres de notification les plus longs en occupent presque toute la place.
//
// Voice : 300×120 au lieu de 266×50. La pastille reste en bas de la fenêtre ;
// l'espace transparent au-dessus accueille la notification de la barre. Les clics
// hors de la pastille passent au travers (`start_click_through`).
const OVERLAY_WIDTH: f64 = 300.0;
const OVERLAY_HEIGHT: f64 = 120.0;

// La taille réelle est 394x118, juste un peu de marge
const OVERLAY_STREAM_WIDTH: f64 = 400.0;
const OVERLAY_STREAM_HEIGHT: f64 = 120.0;

const NOTICE_STATE: &str = "notice";
const LIVE_NOTICE_STATE: &str = "live_notice";

/// Durée d'affichage d'une notification avant que la barre ne l'estompe.
const NOTICE_HOLD: Duration = Duration::from_secs(4);

fn is_live_state(state: &str) -> bool {
    state == "streaming" || state == LIVE_NOTICE_STATE
}

/// La forme de notification qui correspond à la session qu'elle remplace, pour que
/// la fenêtre ne change jamais de taille pour elle. Une notification sans session
/// prend la forme compacte.
fn notice_state(session_is_live: bool) -> &'static str {
    if session_is_live {
        LIVE_NOTICE_STATE
    } else {
        NOTICE_STATE
    }
}

/// Taille de la fenêtre de la barre (logique) pour un état d'interface donné.
fn overlay_dimensions(state: &str) -> (f64, f64) {
    if is_live_state(state) {
        (OVERLAY_STREAM_WIDTH, OVERLAY_STREAM_HEIGHT)
    } else {
        (OVERLAY_WIDTH, OVERLAY_HEIGHT)
    }
}

static LAST_MIC_LEVEL_EMIT: AtomicU64 = AtomicU64::new(0);
const EMIT_THROTTLE_MS: u64 = 33; // environ 30 images par seconde

const OVERLAY_TOP_OFFSET: f64 = 4.0;
const OVERLAY_BOTTOM_OFFSET: f64 = 40.0;

/// Force une fenêtre au premier plan avec l'API Win32
/// Plus fiable que set_always_on_top de Tauri, qui peut être contourné
fn force_overlay_topmost(overlay_window: &tauri::webview::WebviewWindow) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    };

    // Clone, car run_on_main_thread exige 'static
    let overlay_clone = overlay_window.clone();

    // S'assure que l'appel Win32 a lieu sur le thread d'interface
    let _ = overlay_clone.clone().run_on_main_thread(move || {
        if let Ok(hwnd) = overlay_clone.hwnd() {
            unsafe {
                // Force l'ordre Z : place cette fenêtre au premier plan sans changer sa taille ni sa position, ni voler le focus
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    });
}

fn get_monitor_with_cursor(app_handle: &AppHandle) -> Option<tauri::Monitor> {
    if let Some(mouse_location) = input::get_cursor_position(app_handle) {
        if let Ok(monitors) = app_handle.available_monitors() {
            for monitor in monitors {
                // Le curseur (enigo -> GetCursorPos) et les limites du moniteur sont en
                // pixels physiques, donc on les compare directement.
                if is_mouse_within_monitor(mouse_location, monitor.position(), monitor.size()) {
                    return Some(monitor);
                }
            }
        }
    }

    app_handle.primary_monitor().ok().flatten()
}

fn is_mouse_within_monitor(
    mouse_pos: (i32, i32),
    monitor_pos: &PhysicalPosition<i32>,
    monitor_size: &PhysicalSize<u32>,
) -> bool {
    let (mouse_x, mouse_y) = mouse_pos;
    let PhysicalPosition {
        x: monitor_x,
        y: monitor_y,
    } = *monitor_pos;
    let PhysicalSize {
        width: monitor_width,
        height: monitor_height,
    } = *monitor_size;

    mouse_x >= monitor_x
        && mouse_x < (monitor_x + monitor_width as i32)
        && mouse_y >= monitor_y
        && mouse_y < (monitor_y + monitor_height as i32)
}

/// Position de la barre en coordonnées logiques, à partir des bornes complètes
/// de l'écran et des décalages fixes (celui du bas dégage la barre des tâches).
/// Ne sert plus qu'à vérifier qu'un écran est trouvé à la création ; le
/// placement réel passe par `place_windows_overlay`.
fn calculate_overlay_position(
    app_handle: &AppHandle,
    width: f64,
    height: f64,
) -> Option<(f64, f64)> {
    let monitor = get_monitor_with_cursor(app_handle)?;
    let scale = monitor.scale_factor();
    let monitor_x = monitor.position().x as f64 / scale;
    let monitor_y = monitor.position().y as f64 / scale;
    let monitor_width = monitor.size().width as f64 / scale;

    let settings = settings::get_settings(app_handle);

    let x = monitor_x + (monitor_width - width) / 2.0;
    let y = match settings.overlay_position {
        OverlayPosition::Top => monitor_y + OVERLAY_TOP_OFFSET,
        OverlayPosition::Bottom => {
            let bottom = monitor_y + monitor.size().height as f64 / scale;
            bottom - height - OVERLAY_BOTTOM_OFFSET
        }
    };

    Some((x, y))
}

static WINDOWS_OVERLAY_IS_STREAMING: AtomicBool = AtomicBool::new(false);

/// Taille du texte d'accessibilité de Windows (Paramètres > Accessibilité > Taille du
/// texte), un axe distinct de la mise à l'échelle de l'affichage, que WebView2
/// applique comme un zoom du document.
fn windows_text_scale_factor() -> f64 {
    // Absent tant que l'utilisateur n'a pas déplacé le curseur au-delà de 100 % ; stocké en pourcentage.
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Accessibility")
        .and_then(|key| key.get_value::<u32, _>("TextScaleFactor"))
        .map(|percent| (percent as f64 / 100.0).clamp(1.0, 2.25))
        .unwrap_or(1.0)
}

/// Rectangle de la barre en pixels physiques du moniteur de destination, pour que
/// rien ne soit converti avec le DPI du moniteur précédent de la fenêtre.
fn windows_overlay_bounds(
    monitor_position: PhysicalPosition<i32>,
    monitor_size: PhysicalSize<u32>,
    scale: f64,
    text_scale: f64,
    logical_width: f64,
    logical_height: f64,
    overlay_position: OverlayPosition,
) -> (i32, i32, i32, i32) {
    // Agrandit la fenêtre selon l'échelle du texte ; les décalages restent liés au DPI
    // seul, car la carte est collée contre le côté de la fenêtre qui touche le bord de l'écran.
    let content_scale = scale * text_scale;
    let width = (logical_width * content_scale).round().max(1.0) as i32;
    let height = (logical_height * content_scale).round().max(1.0) as i32;
    let x = (monitor_position.x as f64 + (monitor_size.width as f64 - width as f64) / 2.0).round()
        as i32;
    let y = match overlay_position {
        OverlayPosition::Top => {
            (monitor_position.y as f64 + OVERLAY_TOP_OFFSET * scale).round() as i32
        }
        OverlayPosition::Bottom => (monitor_position.y as f64 + monitor_size.height as f64
            - height as f64
            - OVERLAY_BOTTOM_OFFSET * scale)
            .round() as i32,
    };

    (x, y, width, height)
}

/// Déplace et dimensionne la barre en un seul SetWindowPos natif, en contournant la
/// conversion logique au DPI courant de tao, qui place mal les déplacements entre moniteurs.
fn place_windows_overlay(
    app_handle: &AppHandle,
    overlay_window: &tauri::webview::WebviewWindow,
    logical_width: f64,
    logical_height: f64,
) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};

    let monitor = get_monitor_with_cursor(app_handle)
        .ok_or_else(|| "failed to determine the monitor containing the cursor".to_string())?;
    let text_scale = windows_text_scale_factor();
    let (x, y, width, height) = windows_overlay_bounds(
        *monitor.position(),
        *monitor.size(),
        monitor.scale_factor(),
        text_scale,
        logical_width,
        logical_height,
        settings::get_settings(app_handle).overlay_position,
    );
    let hwnd = overlay_window
        .hwnd()
        .map_err(|error| format!("failed to get overlay window handle: {error}"))?;

    unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
        .map_err(|error| format!("failed to set overlay bounds: {error}"))?;
    }

    log::debug!(
        "windows overlay bounds: x={} y={} width={} height={} scale={} text_scale={}",
        x,
        y,
        width,
        height,
        monitor.scale_factor(),
        text_scale
    );
    Ok(())
}

/// Crée la fenêtre de la barre d'enregistrement et la garde masquée par défaut
pub fn create_recording_overlay(app_handle: &AppHandle) {
    let position = calculate_overlay_position(app_handle, OVERLAY_WIDTH, OVERLAY_HEIGHT);
    if position.is_none() {
        debug!("Failed to determine overlay position, not creating overlay window");
        return;
    }

    // La position n'est pas définie au départ : update_overlay_position() fixe la
    // bonne LogicalPosition avant l'affichage de la barre.
    let mut builder = WebviewWindowBuilder::new(
        app_handle,
        "recording_overlay",
        tauri::WebviewUrl::App("src/overlay/index.html".into()),
    )
    .title("Voice : dictée")
    .resizable(false)
    .inner_size(OVERLAY_WIDTH, OVERLAY_HEIGHT)
    .shadow(false)
    .maximizable(false)
    .minimizable(false)
    .closable(false)
    .accept_first_mouse(true)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .transparent(true)
    .focusable(false)
    .focused(false)
    // Voice : exclue des captures et partages d'écran
    // (SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)) sauf si
    // l'utilisateur a désactivé « Masquer la barre au partage d'écran ».
    .content_protected(settings::get_settings(app_handle).bar_hidden_in_screen_share)
    .additional_browser_args(crate::utils::WEBVIEW_BROWSER_ARGS)
    .visible(false);

    if let Some(data_dir) = crate::portable::data_dir() {
        builder = builder.data_directory(data_dir.join("webview"));
    }

    match builder.build() {
        Ok(_) => {
            debug!("Recording overlay window created successfully (hidden)");
        }
        Err(e) => {
            debug!("Failed to create recording overlay window: {}", e);
        }
    }
}

fn show_overlay_state(app_handle: &AppHandle, state: &str) {
    // Voice : la fenêtre principale suit l'état de la barre même quand la barre est désactivée.
    emit_bar_phase(app_handle, state);
    // L'affichage même de la barre dépend de overlay_style ; la position ne choisit
    // que le placement en haut ou en bas. Vérifié ici (hors du thread principal) pour
    // que le cas courant, barre désactivée, ne paie jamais un passage par le thread principal.
    let settings = settings::get_settings(app_handle);
    if settings.overlay_style == OverlayStyle::None {
        return;
    }
    OVERLAY_SESSION_SHOWING.store(true, Ordering::SeqCst);
    OVERLAY_SESSION_LIVE.store(is_live_state(state), Ordering::SeqCst);

    // La suite interroge les écrans et le curseur et modifie la géométrie de
    // la fenêtre : elle passe par le thread principal. run_on_main_thread
    // exécute la fermeture sur place si on y est déjà, sans interblocage.
    let handle = app_handle.clone();
    let state = state.to_string();
    let _ = app_handle.run_on_main_thread(move || show_overlay_state_on_main(&handle, &state));
}

fn show_overlay_state_on_main(app_handle: &AppHandle, state: &str) {
    // Dimensionne la barre pour cet état (compacte ou streaming), puis la positionne.
    let (width, height) = overlay_dimensions(state);
    if let Some(overlay_window) = app_handle.get_webview_window("recording_overlay") {
        // Invalide tout masquage différé encore en cours, venant d'une session précédente
        // (voir `hide_recording_overlay`).
        OVERLAY_SHOW_GENERATION.fetch_add(1, Ordering::SeqCst);

        let size_started = std::time::Instant::now();
        WINDOWS_OVERLAY_IS_STREAMING.store(is_live_state(state), Ordering::Relaxed);
        let size_elapsed = size_started.elapsed();

        let pos_started = std::time::Instant::now();
        let set_pos_elapsed = {
            let set_pos_started = std::time::Instant::now();
            if let Err(error) = place_windows_overlay(app_handle, &overlay_window, width, height) {
                log::error!("Failed to place recording overlay: {error}");
            }
            set_pos_started.elapsed()
        };
        let pos_calc_elapsed = pos_started.elapsed() - set_pos_elapsed;

        let show_started = std::time::Instant::now();
        let _ = overlay_window.show();
        let show_elapsed = show_started.elapsed();

        // Réaffirme avec insistance le « premier plan » dans l'ordre Z natif après l'affichage
        force_overlay_topmost(&overlay_window);

        // Réaffirme les limites après show() : le déplacement avant l'affichage franchit la
        // limite de DPI, et le recalcul de WM_DPICHANGED par tao écrase le premier placement.
        if let Err(error) = place_windows_overlay(app_handle, &overlay_window, width, height) {
            log::error!("Failed to re-assert recording overlay position: {error}");
        }

        log::debug!(
            "overlay '{}': set_size={:?} pos_calc={:?} set_pos={:?} show={:?}",
            state,
            size_elapsed,
            pos_calc_elapsed,
            set_pos_elapsed,
            show_elapsed
        );

        let _ = overlay_window.emit("show-overlay", state);
    }
}

/// Signale à la barre d'enregistrement visible que le flux d'entrée a livré son
/// premier morceau d'échantillons. Le retour sonore utilise le même signal de
/// disponibilité du backend, mais cet événement ciblé est sauté quand les barres
/// sont désactivées.
pub fn emit_recording_ready(app_handle: &AppHandle) {
    if !OVERLAY_ENABLED.load(Ordering::Relaxed) {
        return;
    }

    // L'affichage de la barre passe aussi par une file sur le thread principal. On y
    // met aussi la disponibilité, pour qu'un flux toujours actif très rapide ne puisse
    // pas devancer show-overlay puis être remis à l'état d'armement par le front.
    let handle = app_handle.clone();
    let _ = app_handle.run_on_main_thread(move || {
        let _ = handle.emit_to("recording_overlay", "recording-ready", ());
    });
}

/// Affiche la fenêtre de la barre d'enregistrement avec une animation d'apparition
pub fn show_recording_overlay(app_handle: &AppHandle) {
    show_overlay_state(app_handle, "recording");
}

/// Affiche la grande barre de streaming, qui montre le texte de la transcription en direct
pub fn show_streaming_overlay(app_handle: &AppHandle) {
    show_overlay_state(app_handle, "streaming");
}

/// Affiche la fenêtre de la barre en phase de transcription
pub fn show_transcribing_overlay(app_handle: &AppHandle) {
    show_overlay_state(app_handle, "transcribing");
}

/// Affiche la fenêtre de la barre en phase de traitement
pub fn show_processing_overlay(app_handle: &AppHandle) {
    show_overlay_state(app_handle, "processing");
}

/// Affiche `notice` à la place de la barre de la session et l'estompe après
/// [`NOTICE_HOLD`], sauf si quelque chose de plus récent s'est affiché. Avec la barre
/// désactivée, masque quand même la barre de la session au cas où le réglage aurait
/// changé en cours de session.
pub fn show_overlay_notice(app_handle: &AppHandle, notice: &Notice) {
    emit_bar_state(
        app_handle,
        bar::OverlayState::error(bar::notice_message(notice.code)),
    );
    if !OVERLAY_ENABLED.load(Ordering::Relaxed) {
        hide_recording_overlay(app_handle);
        return;
    }
    OVERLAY_SESSION_SHOWING.store(false, Ordering::SeqCst);

    let state = notice_state(OVERLAY_SESSION_LIVE.load(Ordering::SeqCst));
    let handle = app_handle.clone();
    let notice = notice.clone();
    // Sur le thread principal, pour la même raison que show_overlay_state.
    let _ = app_handle.run_on_main_thread(move || {
        let _ = handle.emit_to("recording_overlay", "overlay-notice", notice);
        show_overlay_state_on_main(&handle, state);

        let generation = OVERLAY_SHOW_GENERATION.load(Ordering::SeqCst);
        OVERLAY_NOTICE_GENERATION.store(generation, Ordering::SeqCst);
        std::thread::spawn(move || {
            std::thread::sleep(NOTICE_HOLD);
            if OVERLAY_SHOW_GENERATION.load(Ordering::SeqCst) == generation {
                hide_recording_overlay(&handle);
            }
        });
    });
}

/// Masque la notification plus tôt, sauf si une nouvelle session l'a remplacée.
pub fn dismiss_overlay_notice(app_handle: &AppHandle) {
    let shown = OVERLAY_SHOW_GENERATION.load(Ordering::SeqCst);
    if OVERLAY_NOTICE_GENERATION.load(Ordering::SeqCst) == shown {
        hide_recording_overlay(app_handle);
    }
}

pub fn is_session_showing() -> bool {
    OVERLAY_SESSION_SHOWING.load(Ordering::SeqCst)
}

/// Met à jour la position de la fenêtre de la barre selon les réglages actuels
pub fn update_overlay_position(app_handle: &AppHandle) {
    // Le positionnement interroge les moniteurs et le curseur et déplace la fenêtre :
    // il doit donc tourner sur le thread principal. Voir show_overlay_state.
    let handle = app_handle.clone();
    let _ = app_handle.run_on_main_thread(move || update_overlay_position_on_main(&handle));
}

fn update_overlay_position_on_main(app_handle: &AppHandle) {
    if let Some(overlay_window) = app_handle.get_webview_window("recording_overlay") {
        let state = if WINDOWS_OVERLAY_IS_STREAMING.load(Ordering::Relaxed) {
            "streaming"
        } else {
            "recording"
        };
        let (width, height) = overlay_dimensions(state);
        if let Err(error) = place_windows_overlay(app_handle, &overlay_window, width, height) {
            log::error!("Failed to update recording overlay position: {error}");
        }
    }
}

/// Compteur de génération incrémenté à chaque affichage de la barre. Le `hide()`
/// différé ci-dessous ne retire la fenêtre que si aucun affichage n'a eu lieu
/// depuis sa programmation : un masquage resté d'une transcription terminée ne peut
/// donc jamais faire tomber la barre d'une session lancée entre-temps, par exemple
/// un appui que le coordinateur a mémorisé pendant que le pipeline était occupé et
/// qu'il a lancé dès qu'il s'est vidé, bien avant la fin du délai de masquage de 300 ms.
static OVERLAY_SHOW_GENERATION: AtomicU64 = AtomicU64::new(0);

/// La génération d'affichage de la dernière notification ; elle est à l'écran tant
/// que cette valeur correspond à `OVERLAY_SHOW_GENERATION`.
static OVERLAY_NOTICE_GENERATION: AtomicU64 = AtomicU64::new(u64::MAX);

/// Actif tant que la barre affiche une session d'enregistrement ou de transcription.
static OVERLAY_SESSION_SHOWING: AtomicBool = AtomicBool::new(false);

/// Indique si la session actuelle de la barre utilise la fenêtre Live. Le style seul
/// ne suffit pas : un modèle sans streaming reçoit aussi la pastille compacte sous Live.
static OVERLAY_SESSION_LIVE: AtomicBool = AtomicBool::new(false);

/// Masque la fenêtre de la barre d'enregistrement avec une animation de disparition
pub fn hide_recording_overlay(app_handle: &AppHandle) {
    OVERLAY_SESSION_SHOWING.store(false, Ordering::SeqCst);
    OVERLAY_SESSION_LIVE.store(false, Ordering::SeqCst);
    // Voice : retour à la barre au repos quand elle reste visible entre les dictées.
    if show_idle_bar(app_handle) {
        return;
    }
    emit_bar_state(
        app_handle,
        bar::OverlayState::new(bar::BarPhase::Idle, false),
    );
    hide_overlay_window(app_handle);
}

/// Estompe la barre et retire sa fenêtre (sans vérifier la barre au repos de Voice).
fn hide_overlay_window(app_handle: &AppHandle) {
    // Masque toujours la barre quels que soient les réglages : si le réglage a changé
    // pendant l'enregistrement, on veut quand même la masquer proprement
    if let Some(overlay_window) = app_handle.get_webview_window("recording_overlay") {
        // Instantané pris avant toute action observable, pour que tout affichage survenant
        // après ce point invalide le masquage différé ci-dessous.
        let scheduled_at = OVERLAY_SHOW_GENERATION.load(Ordering::SeqCst);
        // Émet l'événement qui déclenche l'animation de disparition
        let _ = overlay_window.emit("hide-overlay", ());
        // Masque la fenêtre après un court délai pour laisser l'animation se terminer,
        // sauf si une session plus récente a réaffiché la barre entre-temps.
        let window_clone = overlay_window.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            if OVERLAY_SHOW_GENERATION.load(Ordering::SeqCst) != scheduled_at {
                log::debug!("Skipping stale overlay hide: a newer session is showing the overlay");
                return;
            }
            let _ = window_clone.hide();
        });
    }
}

// Drapeau « barre activée » en cache, tenu synchronisé avec overlay_style. Évite de
// lire le store Tauri à chaque callback audio (environ 24 fois par seconde pendant
// l'enregistrement). Vaut false par défaut pour que le chemin audio n'émette rien
// tant que lib.rs::setup n'a pas rempli le cache à partir des réglages initiaux.
static OVERLAY_ENABLED: AtomicBool = AtomicBool::new(false);

/// Met à jour le drapeau « barre activée » en cache. Appelé depuis `lib.rs` au
/// démarrage après le chargement des réglages, et depuis `change_overlay_style_setting`
/// chaque fois que l'utilisateur change l'affichage de la barre.
pub fn update_overlay_enabled_cache(enabled: bool) {
    OVERLAY_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn emit_levels(app_handle: &AppHandle, levels: &[f32]) {
    // Saute l'émission quand la barre est désactivée. La fenêtre recording_overlay
    // est créée au démarrage quel que soit overlay_style : sans cette garde, le
    // sous-processus WebKit d'une barre masquée traite quand même chaque événement.
    // Chaque événement déclenche une allocation C++ de WebKit qui s'accumule sans
    // limite (mécanisme pas directement caractérisé ; voir le ticket #1279 pour
    // l'enquête). Pour les utilisateurs avec `overlay_style: none`, ce saut
    // supprime la cause amont de cette accumulation.
    if !OVERLAY_ENABLED.load(Ordering::Relaxed) {
        return;
    }

    // Limite à environ 30 images par seconde. Même avec la barre activée, le callback
    // audio brut se déclenche bien plus vite que l'interface n'en a besoin ; plafonner
    // le rythme d'émission réduit le volume d'`eval_script` et d'IPC par trame qui
    // provoque la croissance mémoire de wry du ticket #1279 (amont tauri-apps/wry#1489).
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let last = LAST_MIC_LEVEL_EMIT.load(Ordering::Relaxed);
    if now.saturating_sub(last) < EMIT_THROTTLE_MS {
        return;
    }
    LAST_MIC_LEVEL_EMIT.store(now, Ordering::Relaxed);

    // Ne vise que la fenêtre de la barre. Dans Tauri 2, `AppHandle::emit` et
    // `WebviewWindow::emit` diffusent tous deux à toutes les webviews ; le filtre
    // d'écouteurs de Tauri saute ensuite les webviews sans écouteur enregistré pour
    // l'événement, donc la webview des réglages ne recevait jamais `mic-level`.
    // Mais l'ancien double appel produisait quand même deux appels `eval_script`
    // vers la barre par callback audio (un par .emit()). `emit_to` avec le label de
    // la fenêtre de la barre ne produit qu'un appel eval_script par callback, ce qui
    // divise par deux le travail de dispatch WebKit par callback.
    let _ = app_handle.emit_to("recording_overlay", "mic-level", levels);
}

// ---------------------------------------------------------------------------
// Voice : événement `overlay-state`, barre au repos entre les dictées, « masquer
// une heure ». Les décisions et les textes sont dans `crate::voice::bar`.
// ---------------------------------------------------------------------------

/// Dernier état envoyé, pour une fenêtre qui s'ouvre en cours de session.
static BAR_STATE: std::sync::Mutex<Option<bar::OverlayState>> = std::sync::Mutex::new(None);
/// « Masquer une heure ».
static BAR_VISIBILITY: std::sync::Mutex<bar::Visibility> =
    std::sync::Mutex::new(bar::Visibility::new());

fn bar_visibility() -> std::sync::MutexGuard<'static, bar::Visibility> {
    BAR_VISIBILITY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Envoie l'état de la barre à toutes les fenêtres et le mémorise.
fn emit_bar_state(app_handle: &AppHandle, state: bar::OverlayState) {
    if let Err(error) = app_handle.emit(bar::EVENT, &state) {
        tracing::debug!(%error, "état de la barre non envoyé");
    }
    *BAR_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(state);
}

/// L'`overlay-state` qui correspond à l'un des états de barre amont.
fn emit_bar_phase(app_handle: &AppHandle, state: &str) {
    if let Some(phase) = bar::phase_of_overlay(state) {
        let command = crate::voice::pipeline::is_command_session();
        emit_bar_state(app_handle, bar::OverlayState::new(phase, command));
    }
}

/// L'état actuel de la barre (au repos avant toute dictée).
pub fn current_bar_state() -> bar::OverlayState {
    BAR_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_else(|| bar::OverlayState::new(bar::BarPhase::Idle, false))
}

/// Affiche la barre au repos si l'utilisateur la garde visible et ne l'a pas masquée.
/// Renvoie si elle est affichée.
fn show_idle_bar(app_handle: &AppHandle) -> bool {
    let settings = settings::get_settings(app_handle);
    let wanted = settings.overlay_style != OverlayStyle::None
        && bar_visibility().shows_idle(settings.overlay_always_visible, std::time::Instant::now());
    if !wanted {
        return false;
    }
    emit_bar_state(
        app_handle,
        bar::OverlayState::new(bar::BarPhase::Idle, false),
    );
    let handle = app_handle.clone();
    let _ = app_handle.run_on_main_thread(move || show_overlay_state_on_main(&handle, "idle"));
    true
}

/// Affiche la barre au repos au démarrage quand elle est gardée visible.
pub fn init_idle_bar(app_handle: &AppHandle) {
    show_idle_bar(app_handle);
}

/// Applique un changement de « barre toujours visible » en dehors d'une dictée.
pub fn apply_bar_visibility(app_handle: &AppHandle) {
    if is_session_showing() {
        return;
    }
    if !show_idle_bar(app_handle) {
        hide_overlay_window(app_handle);
    }
}

/// Renvoie la phase actuelle après que la session est devenue une session du mode Commande.
pub fn refresh_bar_command_mode(app_handle: &AppHandle) {
    let state = current_bar_state();
    if state.state != bar::BarPhase::Idle && state.state != bar::BarPhase::Error {
        emit_bar_state(
            app_handle,
            bar::OverlayState::new(state.state, crate::voice::pipeline::is_command_session()),
        );
    }
}

/// Affiche une erreur de Voice (en français, au tutoiement) dans la barre, puis
/// l'estompe comme une notification.
pub fn show_bar_error(app_handle: &AppHandle, message: &str) {
    emit_bar_state(app_handle, bar::OverlayState::error(message));
    if !OVERLAY_ENABLED.load(Ordering::Relaxed) {
        hide_recording_overlay(app_handle);
        return;
    }
    OVERLAY_SESSION_SHOWING.store(false, Ordering::SeqCst);
    let state = notice_state(OVERLAY_SESSION_LIVE.load(Ordering::SeqCst));
    let handle = app_handle.clone();
    let _ = app_handle.run_on_main_thread(move || {
        show_overlay_state_on_main(&handle, state);
        let generation = OVERLAY_SHOW_GENERATION.load(Ordering::SeqCst);
        OVERLAY_NOTICE_GENERATION.store(generation, Ordering::SeqCst);
        std::thread::spawn(move || {
            std::thread::sleep(NOTICE_HOLD);
            if OVERLAY_SHOW_GENERATION.load(Ordering::SeqCst) == generation {
                hide_recording_overlay(&handle);
            }
        });
    });
}

/// « Masquer une heure » : masque la barre au repos pendant une heure. Une dictée
/// affiche quand même la barre pendant qu'elle tourne.
pub fn hide_bar_for_an_hour(app_handle: &AppHandle) {
    bar_visibility().hide_for_an_hour(std::time::Instant::now());
    if !is_session_showing() {
        hide_overlay_window(app_handle);
    }
    crate::tray::update_tray_menu(app_handle);
    let handle = app_handle.clone();
    let spawned = std::thread::Builder::new()
        .name("bar-unhide".into())
        .spawn(move || {
            std::thread::sleep(bar::HIDE_DURATION);
            crate::tray::update_tray_menu(&handle);
            if !is_session_showing() {
                show_idle_bar(&handle);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "réaffichage de la barre non programmé");
    }
}

/// Réaffiche la barre avant la fin de l'heure.
pub fn show_bar_again(app_handle: &AppHandle) {
    bar_visibility().unhide();
    crate::tray::update_tray_menu(app_handle);
    apply_bar_visibility(app_handle);
}

/// Indique si l'utilisateur a masqué la barre pour une heure et que l'heure n'est pas écoulée.
pub fn is_bar_hidden() -> bool {
    bar_visibility().is_hidden(std::time::Instant::now())
}

/// Applique « Masquer la barre au partage d'écran » à la barre ouverte.
pub fn apply_screen_share_protection(app_handle: &AppHandle) {
    let protected = settings::get_settings(app_handle).bar_hidden_in_screen_share;
    if let Some(window) = app_handle.get_webview_window("recording_overlay") {
        if let Err(error) = window.set_content_protected(protected) {
            tracing::warn!(%error, protected, "protection de la barre au partage d'écran non appliquée");
        }
    }
}

/// Le menu du clic droit de la barre (« Masquer une heure », « Ouvrir Voice »), au
/// niveau du curseur. `lib.rs` traite l'entrée choisie.
pub fn show_bar_context_menu(app_handle: &AppHandle) -> tauri::Result<()> {
    use crate::voice::bar_input::CONTEXT_MENU;
    use tauri::menu::{Menu, MenuItem};
    let Some(window) = app_handle.get_webview_window("recording_overlay") else {
        return Ok(());
    };
    let menu = Menu::new(app_handle)?;
    for (id, label) in CONTEXT_MENU {
        menu.append(&MenuItem::with_id(
            app_handle,
            id,
            label,
            true,
            None::<&str>,
        )?)?;
    }
    window.popup_menu(&menu)
}

/// Zones de la page de la barre qui captent la souris ; `None` tant que la page ne les a pas indiquées.
static BAR_HIT_AREAS: std::sync::Mutex<Option<Vec<bar_input::HitArea>>> =
    std::sync::Mutex::new(None);

/// Note l'emplacement de la pastille (et d'une notification visible) ; le reste de
/// la fenêtre de la barre laisse passer les clics.
pub fn set_bar_hit_areas(areas: Vec<bar_input::HitArea>) {
    *BAR_HIT_AREAS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(areas);
}

/// Laisse passer les clics dans la partie transparente de la fenêtre de la barre :
/// un thread suit le curseur et fait ignorer la souris à la fenêtre tant qu'il est
/// hors des zones de [`set_bar_hit_areas`].
pub fn start_click_through(app_handle: &AppHandle) {
    let handle = app_handle.clone();
    let spawned = std::thread::Builder::new()
        .name("bar-click-through".into())
        .spawn(move || click_through_loop(&handle));
    if let Err(error) = spawned {
        tracing::warn!(%error, "clics traversants de la barre non démarrés");
    }
}

fn click_through_loop(app_handle: &AppHandle) {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, IsWindowVisible};

    const ACTIVE: Duration = Duration::from_millis(40);
    const IDLE: Duration = Duration::from_millis(250);
    let mut ignoring = false;
    // Le handle de la fenêtre sous forme d'entier : `HWND` n'est pas `Send`.
    let mut hwnd_value: Option<isize> = None;
    let mut text_scale = (windows_text_scale_factor(), std::time::Instant::now());
    loop {
        let Some(window) = app_handle.get_webview_window("recording_overlay") else {
            std::thread::sleep(IDLE);
            continue;
        };
        let value = match hwnd_value {
            Some(value) => value,
            None => match window.hwnd() {
                Ok(hwnd) => *hwnd_value.insert(hwnd.0 as isize),
                Err(_) => {
                    std::thread::sleep(IDLE);
                    continue;
                }
            },
        };
        let hwnd = HWND(value as *mut core::ffi::c_void);
        // SAFETY : simples requêtes Win32 sur notre propre handle de fenêtre ; un handle
        // périmé les fait seulement échouer.
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        if !visible {
            if ignoring {
                ignoring = window.set_ignore_cursor_events(false).is_err();
            }
            std::thread::sleep(IDLE);
            continue;
        }
        let mut cursor = POINT::default();
        let mut rect = RECT::default();
        // SAFETY : voir plus haut ; les deux écrivent dans des variables locales.
        let ok =
            unsafe { GetCursorPos(&mut cursor).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() };
        if !ok {
            std::thread::sleep(ACTIVE);
            continue;
        }
        if text_scale.1.elapsed() > Duration::from_secs(5) {
            text_scale = (windows_text_scale_factor(), std::time::Instant::now());
        }
        let zoom = window.scale_factor().unwrap_or(1.0) * text_scale.0;
        let catches = {
            let areas = BAR_HIT_AREAS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            bar_input::catches_mouse(
                areas.as_deref(),
                (rect.left, rect.top),
                zoom,
                (cursor.x, cursor.y),
            )
        };
        if catches == ignoring {
            match window.set_ignore_cursor_events(!catches) {
                Ok(()) => ignoring = !catches,
                Err(error) => tracing::debug!(%error, "clics traversants de la barre"),
            }
        }
        std::thread::sleep(ACTIVE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_keeps_the_size_of_its_session() {
        for (session, live) in [("streaming", true), ("recording", false)] {
            assert_eq!(
                overlay_dimensions(notice_state(is_live_state(session))),
                overlay_dimensions(session)
            );
            assert_eq!(is_live_state(session), live);
        }
    }

    #[test]
    fn monitor_hit_test_uses_half_open_physical_bounds() {
        let position = PhysicalPosition::new(-2560, -200);
        let size = PhysicalSize::new(2560, 1440);

        assert!(is_mouse_within_monitor((-2560, -200), &position, &size));
        assert!(is_mouse_within_monitor((-1, 1239), &position, &size));
        assert!(!is_mouse_within_monitor((0, 0), &position, &size));
        assert!(!is_mouse_within_monitor((-1, 1240), &position, &size));
    }

    #[test]
    fn windows_cursor_hit_test_does_not_scale_physical_monitor_bounds() {
        let position = PhysicalPosition::new(1920, 0);
        let size = PhysicalSize::new(3840, 2160);
        let cursor = (5000, 1000);

        assert!(is_mouse_within_monitor(cursor, &position, &size));

        // C'est l'ancienne comparaison à coordonnées mélangées. Elle exclut un curseur
        // visiblement situé sur un écran secondaire à 150 %.
        let scale = 1.5;
        let logical_position = PhysicalPosition::new(
            (position.x as f64 / scale) as i32,
            (position.y as f64 / scale) as i32,
        );
        let logical_size = PhysicalSize::new(
            (size.width as f64 / scale) as u32,
            (size.height as f64 / scale) as u32,
        );
        assert!(!is_mouse_within_monitor(
            cursor,
            &logical_position,
            &logical_size
        ));
    }

    #[test]
    fn windows_overlay_bounds_use_destination_monitor_scale() {
        let monitor_position = PhysicalPosition::new(1920, 0);
        let monitor_size = PhysicalSize::new(3840, 2160);

        assert_eq!(
            windows_overlay_bounds(
                monitor_position,
                monitor_size,
                1.5,
                1.0,
                OVERLAY_WIDTH,
                OVERLAY_HEIGHT,
                OverlayPosition::Bottom,
            ),
            // Voice : fenêtre de barre de 300×120.
            (3615, 1920, 450, 180)
        );
        assert_eq!(
            windows_overlay_bounds(
                monitor_position,
                monitor_size,
                1.5,
                1.0,
                OVERLAY_WIDTH,
                OVERLAY_HEIGHT,
                OverlayPosition::Top,
            ),
            (3615, 6, 450, 180)
        );
    }

    #[test]
    fn windows_overlay_bounds_support_negative_monitor_origins() {
        assert_eq!(
            windows_overlay_bounds(
                PhysicalPosition::new(-2560, -200),
                PhysicalSize::new(2560, 1440),
                1.25,
                1.0,
                OVERLAY_STREAM_WIDTH,
                OVERLAY_STREAM_HEIGHT,
                OverlayPosition::Bottom,
            ),
            (-1530, 1040, 500, 150)
        );
    }

    #[test]
    fn windows_overlay_bounds_grow_with_text_scale_without_moving_the_anchored_edge() {
        let monitor_position = PhysicalPosition::new(-2560, -200);
        let monitor_size = PhysicalSize::new(2560, 1440);

        let (x, y, width, height) = windows_overlay_bounds(
            monitor_position,
            monitor_size,
            1.25,
            1.1,
            OVERLAY_STREAM_WIDTH,
            OVERLAY_STREAM_HEIGHT,
            OverlayPosition::Bottom,
        );
        // 400x120 logiques à 1,25 de DPI x 1,1 de texte, toujours centré horizontalement.
        assert_eq!((x, y, width, height), (-1555, 1025, 550, 165));
        // Bord inférieur inchangé par rapport au cas 1.0 ci-dessus (1040 + 150).
        assert_eq!(y + height, 1190);

        let (_, top_y, _, _) = windows_overlay_bounds(
            monitor_position,
            monitor_size,
            1.25,
            1.1,
            OVERLAY_STREAM_WIDTH,
            OVERLAY_STREAM_HEIGHT,
            OverlayPosition::Top,
        );
        // Le décalage du haut ne suit que l'échelle DPI, donc le bord supérieur ne bouge pas.
        assert_eq!(top_y, -195);
    }
}
