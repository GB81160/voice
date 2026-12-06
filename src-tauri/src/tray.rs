//! Icône et menu de la zone de notification.
//!
//! La zone de notification est pilotée par un unique instantané d'*état voulu*
//! ([`TrayDesired`]) que les appelants mettent à jour par [`set_tray_state`],
//! [`refresh_tray_icon`] et [`update_tray_menu`]. Chacun de ces appels se contente
//! de noter l'intention et de programmer une seule application sur le thread
//! principal, qui compare l'instantané voulu à ce qui est affiché et ne touche la
//! zone de notification native que pour les parties qui ont réellement changé. Les
//! demandes qui arrivent pendant qu'une application est en attente y sont
//! regroupées, donc les rafales de changements d'état n'empilent jamais de travail natif.
//!
//! Pourquoi : auparavant, chaque cycle d'enregistrement reconstruisait le menu
//! complet 3 à 6 fois depuis plusieurs threads, et des reconstructions concurrentes
//! pouvaient s'entrelacer et laisser un menu périmé.
//!
//! Exception : [`set_tray_visibility`] appelle directement la zone de notification.
//! La visibilité est un attribut à part qui ne participe jamais à la comparaison de
//! l'icône et du menu, elle est rare et déclenchée par l'utilisateur, et Tauri la
//! transfère sur le thread principal, donc elle se sérialise de toute façon avec
//! l'application. Réafficher une icône masquée repose sur tray-icon, qui la recrée
//! à partir des dernières icône, menu et infobulle appliqués : ceux-ci ne doivent
//! donc jamais être définis autrement que par l'application.

use crate::managers::history::{HistoryEntry, HistoryManager};
use crate::managers::model::ModelInfo;
use crate::notices::{self, NoticeCode};
use crate::settings;
use crate::tray_i18n::get_tray_translations;
use log::{debug, error, info, trace, warn};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIcon;
use tauri::{AppHandle, Manager, Theme};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayIconState {
    Idle,
    Recording,
    Transcribing,
}

impl TrayIconState {
    /// Recording et Transcribing partagent le même menu (« Annuler » au lieu du
    /// sous-menu des modèles), donc seule la distinction inactif/occupé compte pour le menu.
    fn is_busy(self) -> bool {
        self != TrayIconState::Idle
    }
}

/// Tout ce dont dépend le *menu* de la zone de notification (et l'infobulle). Quand
/// deux instantanés sont égaux, le menu n'est pas reconstruit.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MenuInputs {
    busy: bool,
    /// La notification à afficher comme ligne de menu.
    notice: Option<NoticeCode>,
    locale: String,
    /// Voice : l'utilisateur a masqué la barre pour une heure (« Réafficher la barre »).
    bar_hidden: bool,
}

/// Ce qu'affiche le sous-menu des langues : des entrées `(code, name)`, avec les codes
/// comme identités des langues, dans la graphie sous laquelle `selected_language` est enregistré.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LanguageMenu {
    /// L'entrée cochée : `auto` ou un code.
    active: String,
    /// Auto fonctionne pour ce modèle et ces langues. Sinon, ou s'il faut télécharger
    /// le détecteur, l'entrée est grisée, comme dans les réglages.
    auto_enabled: bool,
    /// Les langues parlées de la personne que le modèle entend, dans son ordre, plus
    /// la langue active quand elle n'en fait pas partie.
    main: Vec<(String, String)>,
    /// Les autres langues du modèle, par nom, dans un sous-menu « Other Languages ».
    others: Vec<(String, String)>,
}

/// Description complète de l'aspect voulu de la zone de notification.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TrayDesired {
    icon_path: &'static str,
    menu: MenuInputs,
}

struct TrayInner {
    /// Intention définie par [`set_tray_state`].
    icon_state: TrayIconState,
    /// Dernier instantané calculé, en attente d'application (ou tout juste appliqué).
    desired: Option<TrayDesired>,
    /// Icône actuellement affichée par la zone de notification native. Mise à jour
    /// seulement quand `set_icon` réussit, pour qu'une mise à jour échouée soit retentée
    /// à la synchronisation suivante.
    applied_icon: Option<&'static str>,
    /// Entrées à partir desquelles le menu natif a été construit avec succès la dernière
    /// fois. L'infobulle dérive des mêmes entrées et est définie au mieux en même temps
    /// que le menu ; elle n'est pas suivie à part.
    applied_menu: Option<MenuInputs>,
    /// Une application est programmée sur le thread principal.
    pending: bool,
    /// Icônes décodées par chemin de ressource, pour que le thread principal ne touche jamais au disque.
    icons: HashMap<&'static str, Image<'static>>,
    /// Attribué à chaque demande de synchronisation dans l'ordre de déclenchement, pour
    /// qu'une demande lente ne puisse pas écraser l'instantané d'une demande déclenchée après elle.
    next_seq: u64,
    /// Numéro de séquence de la demande qui a produit `desired`.
    desired_seq: u64,
}

/// État géré par Tauri qui possède les instantanés voulu et appliqué de la zone de notification.
pub struct TrayState(Mutex<TrayInner>);

impl TrayState {
    pub fn new() -> Self {
        Self(Mutex::new(TrayInner {
            icon_state: TrayIconState::Idle,
            desired: None,
            applied_icon: None,
            applied_menu: None,
            pending: false,
            icons: HashMap::new(),
            next_seq: 0,
            desired_seq: 0,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, TrayInner> {
        self.0.lock().unwrap_or_else(|poisoned| {
            warn!("Tray state mutex was poisoned, recovering");
            poisoned.into_inner()
        })
    }
}

impl Default for TrayState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppTheme {
    Dark,
    Light,
}

/// Renvoie le thème actuel de l'app.
pub fn get_current_theme(app: &AppHandle) -> AppTheme {
    // L'icône de notification se trouve sur la barre des tâches, qui suit le thème du
    // *système* (SystemUsesLightTheme), pas celui de l'app. Avec le mode de
    // personnalisation « Personnalisé », les deux peuvent différer (par exemple barre
    // des tâches sombre et apps claires), et le thème de la fenêtre choisirait une
    // icône invisible sur la barre des tâches.
    if let Some(theme) = windows_taskbar_theme() {
        return theme;
    }

    // Repli : le thème de la fenêtre principale.
    if let Some(main_window) = app.get_webview_window("main") {
        match main_window.theme().unwrap_or(Theme::Dark) {
            Theme::Light => AppTheme::Light,
            Theme::Dark => AppTheme::Dark,
            _ => AppTheme::Dark, // Repli par défaut
        }
    } else {
        AppTheme::Dark
    }
}

/// Lit le thème de la barre des tâches de Windows dans le registre.
///
/// Renvoie None si la valeur manque (les anciens builds de Windows 10 ont alors une
/// barre des tâches sombre par défaut, mais se rabattre sur le thème de la fenêtre
/// est plus sûr que deviner).
fn windows_taskbar_theme() -> Option<AppTheme> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let personalize = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
        .ok()?;
    let system_uses_light: u32 = personalize.get_value("SystemUsesLightTheme").ok()?;
    Some(if system_uses_light == 1 {
        AppTheme::Light
    } else {
        AppTheme::Dark
    })
}

/// Renvoie le chemin de l'icône adaptée au thème et à l'état donnés.
///
/// `badge` marque l'icône au repos quand quelque chose demande de l'attention (une
/// notification). Les états occupés gardent leurs icônes normales. La ligne de menu
/// dit ce qui ne va pas, donc le badge ne varie pas selon le niveau.
pub fn get_icon_path(theme: AppTheme, state: TrayIconState, badge: bool) -> &'static str {
    if badge && state == TrayIconState::Idle {
        return match theme {
            AppTheme::Dark => "resources/tray_idle_warning.png",
            AppTheme::Light => "resources/tray_idle_warning_dark.png",
        };
    }
    match (theme, state) {
        // Le thème sombre utilise des icônes claires
        (AppTheme::Dark, TrayIconState::Idle) => "resources/tray_idle.png",
        (AppTheme::Dark, TrayIconState::Recording) => "resources/tray_recording.png",
        (AppTheme::Dark, TrayIconState::Transcribing) => "resources/tray_transcribing.png",
        // Le thème clair utilise des icônes sombres
        (AppTheme::Light, TrayIconState::Idle) => "resources/tray_idle_dark.png",
        (AppTheme::Light, TrayIconState::Recording) => "resources/tray_recording_dark.png",
        (AppTheme::Light, TrayIconState::Transcribing) => "resources/tray_transcribing_dark.png",
    }
}

/// Définit l'état d'enregistrement affiché par la zone de notification (icône + menu Annuler/modèle).
pub fn set_tray_state(app: &AppHandle, state: TrayIconState) {
    sync_tray_with(app, |inner| inner.icon_state = state);
}

/// Indique si une dictée enregistre, transcrit ou livre son texte. Chaque démarrage,
/// fin et annulation définit l'état de la zone de notification, qui en fait donc foi.
pub fn dictation_in_progress(app: &AppHandle) -> bool {
    app.try_state::<TrayState>()
        .is_some_and(|state| state.lock().icon_state.is_busy())
}

/// Resynchronise la zone de notification après un changement autre que l'état
/// d'enregistrement (thème, notifications). L'état d'enregistrement lui-même est
/// conservé.
pub fn refresh_tray_icon(app: &AppHandle) {
    sync_tray(app);
}

/// Resynchronise la zone de notification après un changement dont dépend le menu
/// (liste, sélection ou état de chargement des modèles, langue, réglages).
pub fn update_tray_menu(app: &AppHandle) {
    sync_tray(app);
}

/// Reconstruit le menu même si rien de ce qu'il affiche n'a changé : cliquer sur une
/// case à cocher la bascule nativement, donc rechoisir l'entrée active la laisserait décochée.
pub fn rebuild_tray_menu(app: &AppHandle) {
    sync_tray_with(app, |inner| inner.applied_menu = None);
}

/// Note l'état voulu actuel de la zone de notification et programme une application
/// sur le thread principal (ou laisse une application déjà en attente le prendre).
/// Ne bloque jamais sur le thread principal.
///
/// L'instantané (réglages, liste des modèles, état de chargement) est calculé
/// volontairement sur le thread *appelant* : l'application sur le thread principal ne
/// doit pas prendre de verrous de managers qu'un worker peut garder pendant un
/// travail lent (voir #1716).
pub fn sync_tray(app: &AppHandle) {
    sync_tray_with(app, |_| {});
}

fn sync_tray_with(app: &AppHandle, update: impl FnOnce(&mut TrayInner)) {
    let Some(state) = app.try_state::<TrayState>() else {
        return;
    };

    // Note l'intention et réserve un numéro de séquence dans une seule section critique,
    // pour que l'ordre des séquences soit celui des demandes de changement d'état.
    let (seq, icon_state) = {
        let mut inner = state.lock();
        update(&mut inner);
        inner.next_seq += 1;
        (inner.next_seq, inner.icon_state)
    };

    // Zone de notification pas encore construite (rappels précoces au démarrage).
    // L'intention est gardée et reprise par la première synchronisation une fois la
    // zone de notification créée.
    if app.try_state::<TrayIcon>().is_none() {
        return;
    }

    let desired = compute_desired(app, icon_state);

    // Décode l'icône hors du thread principal, une fois par chemin, hors du verrou.
    let needs_icon = !state.lock().icons.contains_key(desired.icon_path);
    let loaded_icon = if needs_icon {
        match load_tray_icon(
            app.path()
                .resolve(desired.icon_path, tauri::path::BaseDirectory::Resource),
        ) {
            Ok(image) => Some(image),
            Err(err) => {
                error!("Failed to load tray icon '{}': {err}", desired.icon_path);
                None
            }
        }
    } else {
        None
    };

    let schedule = {
        let mut inner = state.lock();
        if let Some(image) = loaded_icon {
            inner.icons.insert(desired.icon_path, image);
        }
        if seq < inner.desired_seq {
            // Une demande déclenchée après celle-ci a déjà stocké son instantané
            // (et programmé une application). Le nôtre est périmé ; on l'abandonne.
            trace!(
                "tray sync: request {seq} superseded by {}",
                inner.desired_seq
            );
            return;
        }
        inner.desired = Some(desired);
        inner.desired_seq = seq;
        // Si une application est déjà en attente, elle lira l'instantané qu'on vient
        // de stocker ; sinon, on en programme une.
        !std::mem::replace(&mut inner.pending, true)
    };

    if schedule {
        post_apply(app);
    } else {
        trace!("tray sync: apply already pending");
    }
}

fn compute_desired(app: &AppHandle, icon_state: TrayIconState) -> TrayDesired {
    let settings = settings::get_settings(app);
    let theme = get_current_theme(app);
    let notice = notices::tray_headline(app);
    let badge = notice.is_some();
    // Voice : le menu ne propose aucun choix de modèle ni de langue (français uniquement,
    // `voice::policy` ; les modèles se choisissent dans la fenêtre), voir
    // `voice::tray_menu`.

    TrayDesired {
        icon_path: get_icon_path(theme, icon_state, badge),
        menu: MenuInputs {
            busy: icon_state.is_busy(),
            notice: notice.map(|notice| notice.code),
            locale: settings.app_language,
            bar_hidden: crate::overlay::is_bar_hidden(),
        },
    }
}

/// Le sous-menu des langues pour `model`, à l'image du sélecteur de la fenêtre des
/// réglages : ce qui est coché est ce que la transcription utilisera. `None` quand il
/// n'y a rien à choisir. Voice ne l'affiche jamais ; seuls les tests l'appellent.
#[cfg_attr(not(test), allow(dead_code))]
fn language_menu(
    settings: &settings::AppSettings,
    model: &ModelInfo,
    detector_ready: bool,
) -> Option<LanguageMenu> {
    use crate::catalog::language_identity;
    use crate::language_detection::LanguageStatus;

    if !model.supports_language_selection {
        return None;
    }

    let (active, auto_enabled) =
        match crate::language_detection::status_for(settings, Some(model), detector_ready) {
            LanguageStatus::Auto => ("auto".to_string(), true),
            LanguageStatus::Selected { language } => (language_identity(&language), true),
            LanguageStatus::DetectorMissing { fallback: language }
            | LanguageStatus::AutoUnavailable { language, .. } => {
                (language_identity(&language), false)
            }
        };

    let mut codes: Vec<String> = Vec::new();
    for code in model
        .supported_languages
        .iter()
        .map(|c| language_identity(c))
    {
        if !codes.contains(&code) {
            codes.push(code);
        }
    }

    let mut main: Vec<String> = Vec::new();
    let spoken = settings
        .spoken_languages
        .iter()
        .map(|c| language_identity(c));
    for code in spoken.chain((active != "auto").then(|| active.clone())) {
        if codes.contains(&code) && !main.contains(&code) {
            main.push(code);
        }
    }

    let named = |code: &String| (code.clone(), crate::languages::language_name(code));
    let mut others: Vec<(String, String)> = codes
        .iter()
        .filter(|code| !main.contains(code))
        .map(named)
        .collect();
    others.sort_by(|a, b| a.1.cmp(&b.1));

    if usize::from(auto_enabled) + main.len() + others.len() < 2 {
        return None;
    }
    Some(LanguageMenu {
        active,
        auto_enabled,
        main: main.iter().map(named).collect(),
        others,
    })
}

// Voice : la zone de notification n'a pas de sous-menu des langues ; gardé pour rester proche de l'amont.
#[allow(dead_code)]
fn language_submenu(
    app: &AppHandle,
    strings: &crate::tray_i18n::TrayStrings,
    menu: &LanguageMenu,
) -> tauri::Result<Submenu<tauri::Wry>> {
    let active_label = if menu.active == "auto" {
        strings.auto_language.clone()
    } else {
        crate::languages::language_name(&menu.active)
    };
    let submenu = Submenu::with_id(
        app,
        "language_submenu",
        format!("{} ({})", strings.language, active_label),
        true,
    )?;
    let item = |code: &str, label: &str, enabled: bool| {
        CheckMenuItem::with_id(
            app,
            format!("language_select:{code}"),
            label,
            enabled,
            menu.active == code,
            None::<&str>,
        )
    };

    submenu.append(&item("auto", &strings.auto_language, menu.auto_enabled)?)?;
    if !menu.main.is_empty() {
        submenu.append(&PredefinedMenuItem::separator(app)?)?;
        for (code, name) in &menu.main {
            submenu.append(&item(code, name, true)?)?;
        }
    }
    if !menu.others.is_empty() {
        submenu.append(&PredefinedMenuItem::separator(app)?)?;
        let others = Submenu::with_id(app, "language_others", &strings.other_languages, true)?;
        for (code, name) in &menu.others {
            others.append(&item(code, name, true)?)?;
        }
        submenu.append(&others)?;
    }
    Ok(submenu)
}

fn post_apply(app: &AppHandle) {
    let handle = app.clone();
    if let Err(err) = app.run_on_main_thread(move || apply_on_main(&handle)) {
        // La boucle d'événements a disparu (arrêt). On remet `pending` à zéro pour qu'un
        // appel ultérieur éventuel n'attende pas indéfiniment une application qui n'aura jamais lieu.
        error!("Failed to dispatch tray update to the main thread: {err}");
        if let Some(state) = app.try_state::<TrayState>() {
            state.lock().pending = false;
        }
    }
}

/// Le seul à écrire dans la zone de notification native. Tourne sur le thread principal.
fn apply_on_main(app: &AppHandle) {
    let Some(state) = app.try_state::<TrayState>() else {
        return;
    };
    let Some(tray) = app.try_state::<TrayIcon>() else {
        return;
    };

    let started = Instant::now();
    let (desired, icon, icon_changed, menu_changed) = {
        let mut inner = state.lock();
        inner.pending = false;
        let Some(desired) = inner.desired.clone() else {
            return;
        };
        let icon_changed = inner.applied_icon != Some(desired.icon_path);
        let menu_changed = inner.applied_menu.as_ref() != Some(&desired.menu);
        if !icon_changed && !menu_changed {
            trace!("tray apply: nothing changed");
            return;
        }
        let icon = inner.icons.get(desired.icon_path).cloned();
        (desired, icon, icon_changed, menu_changed)
    };

    // Chaque partie n'est notée comme appliquée que si son appel natif a réussi, pour
    // qu'un échec passager soit retenté à la synchronisation suivante au lieu d'être
    // mémorisé comme affiché.
    let mut icon_ok = false;
    if icon_changed {
        match icon {
            Some(image) => match tray.set_icon_with_as_template(Some(image), true) {
                Ok(()) => icon_ok = true,
                Err(err) => error!("Failed to update tray icon '{}': {err}", desired.icon_path),
            },
            None => error!("Tray icon '{}' is not loaded", desired.icon_path),
        }
    }

    let mut menu_ok = false;
    if menu_changed {
        match build_menu(app, &desired.menu) {
            Ok((menu, tooltip)) => match tray.set_menu(Some(menu)) {
                Ok(()) => {
                    menu_ok = true;
                    // Au mieux : journalisé, pas retenté. L'infobulle est cosmétique
                    // et ne peut échouer que sous Windows, où un appel
                    // Shell_NotifyIcon qui échoue signifie que l'icône échoue aussi.
                    // Conditionner `menu_ok` à elle relancerait la reconstruction complète
                    // du menu à chaque synchronisation pour la modification la moins coûteuse.
                    if let Err(err) = tray.set_tooltip(Some(tooltip)) {
                        error!("Failed to set tray tooltip: {err}");
                    }
                }
                Err(err) => error!("Failed to set tray menu: {err}"),
            },
            Err(err) => error!("Failed to build tray menu: {err}"),
        }
    }

    {
        let mut inner = state.lock();
        if icon_ok {
            inner.applied_icon = Some(desired.icon_path);
        }
        if menu_ok {
            inner.applied_menu = Some(desired.menu.clone());
        }
    }

    debug!(
        "tray apply: icon={} menu={} busy={} took={:?}",
        if icon_changed {
            desired.icon_path
        } else {
            "unchanged"
        },
        if menu_changed { "rebuilt" } else { "unchanged" },
        desired.menu.busy,
        started.elapsed()
    );
}

fn load_tray_icon(resolved_icon_path: tauri::Result<PathBuf>) -> tauri::Result<Image<'static>> {
    let resolved_icon_path = resolved_icon_path?;
    Image::from_path(&resolved_icon_path).map(Image::to_owned)
}

pub fn tray_tooltip() -> String {
    version_label()
}

fn version_label() -> String {
    if cfg!(debug_assertions) {
        format!("Voice v{} (dev)", env!("CARGO_PKG_VERSION"))
    } else {
        format!("Voice v{}", env!("CARGO_PKG_VERSION"))
    }
}

/// Construit le menu et l'infobulle de la zone de notification pour les entrées
/// données. Pur vis-à-vis de l'état de l'app : tout ce dont il dépend est dans `inputs`.
fn build_menu(app: &AppHandle, inputs: &MenuInputs) -> tauri::Result<(Menu<tauri::Wry>, String)> {
    let strings = get_tray_translations(Some(inputs.locale.clone()));

    // Un clic ouvre la fenêtre, dont le pied de page donne les détails.
    let notice_line = inputs
        .notice
        .map(|code| {
            let label = code.tray_title(&strings);
            MenuItem::with_id(app, "notice", label, true, None::<&str>)
        })
        .transpose()?;

    // Voice : le menu de la zone de notification, venant de
    // `voice::tray_menu`. La ligne de version amont, le sous-menu des modèles, la
    // vérification de mise à jour et « copier la dernière transcription » sont omis.
    let quit_accelerator = Some("Ctrl+Q");
    let menu = Menu::new(app)?;
    let state = crate::voice::tray_menu::MenuState {
        busy: inputs.busy,
        bar_hidden: inputs.bar_hidden,
    };
    for entry in crate::voice::tray_menu::entries(state) {
        match entry {
            crate::voice::tray_menu::Entry::Item { id, label } => {
                let accelerator = (id == crate::voice::tray_menu::QUIT)
                    .then_some(quit_accelerator)
                    .flatten();
                menu.append(&MenuItem::with_id(app, id, label, true, accelerator)?)?;
            }
            crate::voice::tray_menu::Entry::Separator => {
                menu.append(&PredefinedMenuItem::separator(app)?)?;
            }
        }
    }
    let separator = || PredefinedMenuItem::separator(app);
    let version_label = version_label();

    // Voice : les avertissements passent en premier, pour être la première chose
    // actionnable visible (l'amont les plaçait sous sa ligne de version).
    let tooltip = version_label;
    let mut position = 0;
    if let Some(notice_item) = notice_line {
        menu.insert(&notice_item, position)?;
        position += 1;
    }
    if position > 0 {
        menu.insert(&separator()?, position)?;
    }

    Ok((menu, tooltip))
}

fn last_transcript_text(entry: &HistoryEntry) -> &str {
    entry
        .post_processed_text
        .as_deref()
        .unwrap_or(&entry.transcription_text)
}

pub fn set_tray_visibility(app: &AppHandle, visible: bool) {
    let tray = app.state::<TrayIcon>();
    if let Err(e) = tray.set_visible(visible) {
        error!("Failed to set tray visibility: {}", e);
    } else {
        info!("Tray visibility set to: {}", visible);
    }
}

pub fn copy_last_transcript(app: &AppHandle) {
    let history_manager = app.state::<Arc<HistoryManager>>();
    let entry = match history_manager.get_latest_completed_entry() {
        Ok(Some(entry)) => entry,
        Ok(None) => {
            warn!("No completed transcription history entries available for tray copy.");
            return;
        }
        Err(err) => {
            error!(
                "Failed to fetch last completed transcription entry: {}",
                err
            );
            return;
        }
    };

    let text = last_transcript_text(&entry);
    if text.trim().is_empty() {
        warn!("Last completed transcription is empty; skipping tray copy.");
        return;
    }

    if let Err(err) = app.clipboard().write_text(text) {
        error!("Failed to copy last transcript to clipboard: {}", err);
        return;
    }

    info!("Copied last transcript to clipboard via tray.");
}

#[cfg(test)]
mod tests {
    use super::{
        get_icon_path, language_menu, last_transcript_text, load_tray_icon, AppTheme, MenuInputs,
        TrayDesired, TrayIconState,
    };
    use crate::managers::history::HistoryEntry;
    use crate::managers::model::{ModelInfo, ModelSource};
    use crate::settings::{get_default_settings, AppSettings};

    fn codes(list: &str) -> Vec<String> {
        list.split_whitespace().map(String::from).collect()
    }

    fn model(languages: &str, detects: bool) -> ModelInfo {
        let supported_languages = codes(languages);
        ModelInfo {
            id: "test".to_string(),
            name: "Test".to_string(),
            description: String::new(),
            filename: String::new(),
            source: ModelSource::Url {
                url: String::new(),
                sha256: None,
            },
            size_mb: 0,
            is_downloaded: true,
            is_downloading: false,
            partial_size: 0,
            accuracy_score: 0.0,
            speed_score: 0.0,
            supports_translation: false,
            is_recommended: false,
            supports_language_selection: supported_languages.len() > 1,
            supported_languages,
            is_custom: false,
            supports_streaming: false,
            supports_language_detection: detects,
        }
    }

    fn settings(intent: &str, spoken: &str) -> AppSettings {
        let mut settings = get_default_settings();
        settings.selected_language = intent.to_string();
        settings.spoken_languages = codes(spoken);
        settings
    }

    fn entries(list: &[(String, String)]) -> Vec<&str> {
        list.iter().map(|(code, _)| code.as_str()).collect()
    }

    #[test]
    fn language_menu_leads_with_spoken_languages() {
        let menu = language_menu(
            &settings("auto", "fr en"),
            &model("en de fr ja", true),
            true,
        )
        .expect("menu");
        assert_eq!(menu.active, "auto");
        assert!(menu.auto_enabled);
        assert_eq!(entries(&menu.main), ["fr", "en"]);
        // Les autres par nom anglais : German, Japanese.
        assert_eq!(entries(&menu.others), ["de", "ja"]);
    }

    #[test]
    fn language_menu_shows_the_active_language_outside_spoken_ones() {
        let menu =
            language_menu(&settings("ja", "en"), &model("en de ja", true), true).expect("menu");
        assert_eq!(menu.active, "ja");
        assert_eq!(entries(&menu.main), ["en", "ja"]);
        assert_eq!(entries(&menu.others), ["de"]);
    }

    #[test]
    fn language_menu_collapses_spellings() {
        let menu = language_menu(&settings("auto", "no"), &model("en-US nb no", true), true)
            .expect("menu");
        assert_eq!(entries(&menu.main), ["nb"]);
        assert_eq!(entries(&menu.others), ["en"]);
    }

    #[test]
    fn language_menu_checks_the_fallback_without_the_detector() {
        let menu = language_menu(&settings("auto", "en fr"), &model("en fr de", false), false)
            .expect("menu");
        assert_eq!(menu.active, "en");
        assert!(!menu.auto_enabled);
    }

    #[test]
    fn language_menu_hidden_without_a_choice() {
        assert_eq!(
            language_menu(&settings("auto", "en"), &model("en", false), true),
            None
        );
    }

    fn build_entry(transcription: &str, post_processed: Option<&str>) -> HistoryEntry {
        HistoryEntry {
            id: 1,
            file_name: "voice-1.wav".to_string(),
            timestamp: 0,
            saved: false,
            title: "Recording".to_string(),
            transcription_text: transcription.to_string(),
            post_processed_text: post_processed.map(|text| text.to_string()),
            post_process_prompt: None,
            post_process_requested: false,
            source_name: None,
            language: None,
            language_source: None,
        }
    }

    fn inputs(busy: bool) -> MenuInputs {
        MenuInputs {
            busy,
            notice: None,
            locale: "en".to_string(),
            bar_hidden: false,
        }
    }

    #[test]
    fn uses_post_processed_text_when_available() {
        let entry = build_entry("raw", Some("processed"));
        assert_eq!(last_transcript_text(&entry), "processed");
    }

    #[test]
    fn falls_back_to_raw_transcription() {
        let entry = build_entry("raw", None);
        assert_eq!(last_transcript_text(&entry), "raw");
    }

    #[test]
    fn tray_icon_resolution_failure_is_returned_instead_of_panicking() {
        assert!(load_tray_icon(Err(tauri::Error::UnknownPath)).is_err());
    }

    #[test]
    fn tray_icon_returns_err_when_file_does_not_exist() {
        let dir = tempfile::tempdir().expect("failed to create tempdir");
        let missing = dir.path().join("does_not_exist.png");
        assert!(load_tray_icon(Ok(missing)).is_err());
    }

    #[test]
    fn recording_and_transcribing_share_a_menu() {
        // L'icône diffère mais les entrées du menu sont identiques, donc une transition
        // Recording -> Transcribing ne doit pas reconstruire le menu.
        let recording = TrayDesired {
            icon_path: "resources/tray_recording.png",
            menu: inputs(TrayIconState::Recording.is_busy()),
        };
        let transcribing = TrayDesired {
            icon_path: "resources/tray_transcribing.png",
            menu: inputs(TrayIconState::Transcribing.is_busy()),
        };
        assert_ne!(recording.icon_path, transcribing.icon_path);
        assert_eq!(recording.menu, transcribing.menu);
    }

    #[test]
    fn the_badge_shows_at_idle_only_and_exists() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for theme in [AppTheme::Dark, AppTheme::Light] {
            let badged = get_icon_path(theme.clone(), TrayIconState::Idle, true);
            assert_ne!(
                badged,
                get_icon_path(theme.clone(), TrayIconState::Idle, false)
            );
            assert!(root.join(badged).is_file(), "{badged} is missing");
            assert_eq!(
                get_icon_path(theme.clone(), TrayIconState::Recording, true),
                get_icon_path(theme, TrayIconState::Recording, false)
            );
        }
    }

    #[test]
    fn idle_and_busy_menus_differ() {
        assert_ne!(inputs(false), inputs(true));
    }
}
