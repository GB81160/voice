//! Module de gestion des raccourcis clavier
//!
//! Ce module offre une interface unifiée pour les raccourcis clavier, avec
//! plusieurs implémentations de backend :
//!
//! - `tauri` : utilise le plugin global-shortcut intégré à Tauri
//! - `keyboard_hook` : utilise la bibliothèque voice-keys pour plus de contrôle
//!
//! L'implémentation active est déterminée par le réglage `keyboard_implementation`
//! et peut être changée à l'exécution.

mod handler;
pub mod keyboard_hook;
pub mod tauri_impl;

use log::{debug, error, info, warn};
use serde::Serialize;
use specta::Type;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager};

use crate::settings::{
    self, get_settings, AutoSubmitKey, ChineseScript, ClipboardHandling, KeyboardImplementation,
    LanguageDetectionMode, OverlayPosition, OverlayStyle, PasteMethod, ShortcutActivation,
    ShortcutBinding, SoundTheme, Theme, VadBackend,
};
use crate::tray;

// Remarque : les commandes sont accessibles via shortcut::keyboard_hook:: dans lib.rs

/// Voice : indique si le raccourci `id` est enregistré avec les autres. `cancel`
/// n'est enregistré que pendant l'enregistrement ; le raccourci de post-traitement
/// amont est retiré (le nettoyage suit le niveau réglé dans Style) ; le mode
/// Commande suit son réglage.
pub fn binding_is_active(id: &str, settings: &settings::AppSettings) -> bool {
    match id {
        "cancel" | "transcribe_with_post_process" => false,
        crate::voice::hotkey::COMMAND_BINDING => settings.command_mode_enabled,
        _ => true,
    }
}

/// Initialise les raccourcis avec l'implémentation configurée
pub fn init_shortcuts(app: &AppHandle) {
    let user_settings = settings::load_or_create_app_settings(app);

    // Vérifie quelle implémentation utiliser
    match user_settings.keyboard_implementation {
        KeyboardImplementation::Tauri => {
            tauri_impl::init_shortcuts(app);
        }
        KeyboardImplementation::KeyboardHook => {
            if let Err(e) = keyboard_hook::init_shortcuts(app) {
                error!("Failed to initialize voice-keys shortcuts: {}", e);
                // Se rabat sur l'implémentation Tauri et enregistre ce repli
                warn!("Falling back to Tauri global shortcut implementation and saving fallback to settings");

                // Met à jour les réglages pour enregistrer le repli, afin de ne pas réessayer le hook clavier au prochain lancement
                let mut settings = settings::get_settings(app);
                settings.keyboard_implementation = KeyboardImplementation::Tauri;
                settings::write_settings(app, settings);

                tauri_impl::init_shortcuts(app);
            }
        }
        KeyboardImplementation::None => {
            info!("Built-in keyboard shortcuts disabled; use CLI flags");
        }
    }
}

/// Indique si le cycle de vie de l'enregistrement veut actuellement le raccourci d'annulation.
/// Écrit de façon synchrone par start/stop, donc contient toujours la dernière demande.
static CANCEL_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Indique si le raccourci d'annulation est réellement enregistré auprès du backend.
/// Le verrou sérialise aussi les passes de réconciliation.
static CANCEL_REGISTERED: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

/// Enregistre le raccourci d'annulation (appelé au début de l'enregistrement)
pub fn register_cancel_shortcut(app: &AppHandle) {
    CANCEL_REQUESTED.store(true, Ordering::SeqCst);
    schedule_cancel_reconcile(app);
}

/// Désenregistre le raccourci d'annulation (appelé à la fin de l'enregistrement)
pub fn unregister_cancel_shortcut(app: &AppHandle) {
    CANCEL_REQUESTED.store(false, Ordering::SeqCst);
    schedule_cancel_reconcile(app);
}

/// Applique l'état d'annulation demandé hors du thread appelant. Start et stop
/// tournent sur le thread du gestionnaire de raccourcis, qui ne doit pas bloquer sur
/// l'enregistrement : le travail est donc lancé dans une tâche. Les tâches lancées
/// peuvent s'exécuter dans n'importe quel ordre (un enregistrement très court peut
/// voir sa tâche de désenregistrement passer avant celle d'enregistrement), donc
/// chaque passe applique la dernière demande au lieu de l'action qui l'a programmée.
fn schedule_cancel_reconcile(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        reconcile_cancel_shortcut(&app);
    });
}

fn reconcile_cancel_shortcut(app: &AppHandle) {
    let mut registered = CANCEL_REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
    let requested = CANCEL_REQUESTED.load(Ordering::SeqCst);
    if requested == *registered {
        return;
    }

    let Some(cancel_binding) = get_settings(app).bindings.get("cancel").cloned() else {
        return;
    };

    if requested {
        match register_shortcut(app, cancel_binding) {
            Ok(()) => *registered = true,
            Err(e) => error!("Failed to register cancel shortcut: {}", e),
        }
    } else {
        match unregister_shortcut(app, cancel_binding) {
            Ok(()) => *registered = false,
            Err(e) => error!("Failed to unregister cancel shortcut: {}", e),
        }
    }
}

/// Enregistre un raccourci avec l'implémentation adaptée
pub fn register_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let settings = get_settings(app);
    match settings.keyboard_implementation {
        KeyboardImplementation::Tauri => tauri_impl::register_shortcut(app, binding),
        KeyboardImplementation::KeyboardHook => keyboard_hook::register_shortcut(app, binding),
        KeyboardImplementation::None => Ok(()),
    }
}

/// Désenregistre un raccourci avec l'implémentation adaptée
pub fn unregister_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let settings = get_settings(app);
    match settings.keyboard_implementation {
        KeyboardImplementation::Tauri => tauri_impl::unregister_shortcut(app, binding),
        KeyboardImplementation::KeyboardHook => keyboard_hook::unregister_shortcut(app, binding),
        KeyboardImplementation::None => Ok(()),
    }
}

// ============================================================================
// Commandes de gestion des raccourcis
// ============================================================================

#[derive(Serialize, Type)]
pub struct BindingResponse {
    success: bool,
    binding: Option<ShortcutBinding>,
    error: Option<String>,
}

#[tauri::command]
#[specta::specta]
pub fn change_binding(
    app: AppHandle,
    id: String,
    binding: String,
) -> Result<BindingResponse, String> {
    // Refuse les raccourcis vides : chaque raccourci doit avoir une valeur
    if binding.trim().is_empty() {
        return Err(crate::voice::shortcuts::messages::EMPTY.to_string());
    }

    let mut settings = settings::get_settings(&app);

    // Récupère le raccourci à modifier, ou le crée à partir des valeurs par défaut s'il n'existe pas
    let binding_to_modify = match settings.bindings.get(&id) {
        Some(binding) => binding.clone(),
        None => {
            // Essaie de récupérer le raccourci par défaut pour cet identifiant
            let default_settings = settings::get_default_settings();
            match default_settings.bindings.get(&id) {
                Some(default_binding) => {
                    warn!(
                        "Binding '{}' not found in settings, creating from defaults",
                        id
                    );
                    default_binding.clone()
                }
                None => {
                    warn!(
                        "change_binding error: Binding with id '{}' not found in defaults",
                        id
                    );
                    return Ok(BindingResponse {
                        success: false,
                        binding: None,
                        error: Some("Ce raccourci n'existe pas dans Voice.".to_string()),
                    });
                }
            }
        }
    };

    // S'il s'agit du raccourci d'annulation, on met juste à jour les réglages et on sort
    // Il est géré dynamiquement, donc on ne l'enregistre ni ne le désenregistre ici
    if id == "cancel" {
        if let Some(mut b) = settings.bindings.get(&id).cloned() {
            b.current_binding = binding;
            settings.bindings.insert(id.clone(), b.clone());
            settings::write_settings(&app, settings);
            return Ok(BindingResponse {
                success: true,
                binding: Some(b.clone()),
                error: None,
            });
        }
    }

    // Désenregistre le raccourci existant
    if let Err(e) = unregister_shortcut(&app, binding_to_modify.clone()) {
        let error_msg = format!("Failed to unregister shortcut: {}", e);
        error!("change_binding error: {}", error_msg);
    }

    // Valide le nouveau raccourci pour l'implémentation clavier actuelle
    if let Err(e) = validate_shortcut_for_implementation(&binding, settings.keyboard_implementation)
    {
        warn!("change_binding validation error: {}", e);
        restore_registration(&app, &binding_to_modify);
        return Err(e);
    }

    // Crée un raccourci mis à jour
    let mut updated_binding = binding_to_modify.clone();
    updated_binding.current_binding = binding;

    // Enregistre le nouveau raccourci
    if let Err(e) = register_shortcut(&app, updated_binding.clone()) {
        error!("change_binding error: Failed to register shortcut: {}", e);
        restore_registration(&app, &binding_to_modify);
        // Les implémentations formulent déjà leurs erreurs pour la personne.
        return Ok(BindingResponse {
            success: false,
            binding: None,
            error: Some(e),
        });
    }

    // Met à jour le raccourci dans les réglages
    settings.bindings.insert(id, updated_binding.clone());

    // Enregistre les réglages
    settings::write_settings(&app, settings);

    // Renvoie le raccourci mis à jour
    Ok(BindingResponse {
        success: true,
        binding: Some(updated_binding),
        error: None,
    })
}

/// Réenregistre au mieux le raccourci précédent après un changement échoué, pour
/// qu'un échec laisse le raccourci de l'utilisateur fonctionner exactement comme avant.
fn restore_registration(app: &AppHandle, binding: &ShortcutBinding) {
    if let Err(e) = register_shortcut(app, binding.clone()) {
        error!(
            "Failed to restore previous binding '{}' ({}): {}",
            binding.id, binding.current_binding, e
        );
    }
}

#[tauri::command]
#[specta::specta]
pub fn reset_binding(app: AppHandle, id: String) -> Result<BindingResponse, String> {
    let binding = settings::get_stored_binding(&settings::get_settings(&app), &id)?;
    change_binding(app, id, binding.default_binding)
}

/// Désenregistre tous les raccourcis pendant que l'utilisateur enregistre un nouveau
/// raccourci dans l'interface, pour qu'aucun raccourci existant ne puisse se
/// déclencher (ni avaler les frappes) en pleine capture. Le raccourci "cancel"
/// n'est pas touché : il est géré dynamiquement par le cycle de vie de l'enregistrement.
pub fn suspend_all_shortcuts(app: &AppHandle) {
    for (id, binding) in settings::get_bindings(app) {
        if id == "cancel" {
            continue;
        }
        if let Err(e) = unregister_shortcut(app, binding) {
            debug!(
                "suspend_all_shortcuts: could not unregister '{}': {}",
                id, e
            );
        }
    }
}

/// Réenregistre tous les raccourcis depuis les réglages à la fin de l'enregistrement
/// d'un raccourci. Enregistrer un raccourci déjà enregistré échoue proprement dans
/// les deux implémentations : c'est donc idempotent et sûr sur tous les chemins de sortie.
pub fn resume_all_shortcuts(app: &AppHandle) {
    let settings = get_settings(app);
    for (id, binding) in &settings.bindings {
        if !binding_is_active(id, &settings) {
            continue;
        }
        if let Err(e) = register_shortcut(app, binding.clone()) {
            debug!("resume_all_shortcuts: could not register '{}': {}", id, e);
        }
    }
}

/// Désenregistre temporairement tous les raccourcis pendant que l'utilisateur
/// enregistre un raccourci dans l'interface. Évite de déclencher des actions pendant
/// l'enregistrement des touches.
#[tauri::command]
#[specta::specta]
pub fn suspend_all_bindings(app: AppHandle) -> Result<(), String> {
    suspend_all_shortcuts(&app);
    Ok(())
}

/// Réenregistre tous les raccourcis une fois que l'utilisateur a fini l'enregistrement.
#[tauri::command]
#[specta::specta]
pub fn resume_all_bindings(app: AppHandle) -> Result<(), String> {
    resume_all_shortcuts(&app);
    Ok(())
}

// ============================================================================
// Changement d'implémentation clavier
// ============================================================================

/// Résultat d'un changement d'implémentation clavier
#[derive(Serialize, Type)]
pub struct ImplementationChangeResult {
    pub success: bool,
    /// Liste des identifiants de raccourcis remis aux valeurs par défaut pour incompatibilité
    pub reset_bindings: Vec<String>,
}

/// Change l'implémentation clavier à l'exécution.
/// Désenregistre tous les raccourcis de l'ancienne implémentation, valide les
/// raccourcis pour la nouvelle (en remettant les invalides aux valeurs par défaut),
/// puis les enregistre auprès de la nouvelle implémentation.
#[tauri::command]
#[specta::specta]
pub fn change_keyboard_implementation_setting(
    app: AppHandle,
    implementation: String,
) -> Result<ImplementationChangeResult, String> {
    let current_settings = settings::get_settings(&app);
    let current_impl = current_settings.keyboard_implementation;
    let new_impl = parse_keyboard_implementation(&implementation);

    // Même implémentation : rien à faire
    if current_impl == new_impl {
        return Ok(ImplementationChangeResult {
            success: true,
            reset_bindings: vec![],
        });
    }

    info!(
        "Switching keyboard implementation from {:?} to {:?}",
        current_impl, new_impl
    );

    // Désenregistre tous les raccourcis de l'implémentation actuelle
    unregister_all_shortcuts(&app, current_impl);

    // Met à jour le réglage
    let mut settings = settings::get_settings(&app);
    settings.keyboard_implementation = new_impl;
    settings::write_settings(&app, settings);

    // Initialise la nouvelle implémentation si besoin (le hook clavier a besoin d'un état)
    if new_impl == KeyboardImplementation::KeyboardHook
        && initialize_keyboard_hook_with_rollback(&app)?
    {
        // Raccourcis déjà enregistrés pendant l'initialisation.
        return Ok(ImplementationChangeResult {
            success: true,
            reset_bindings: vec![],
        });
    }

    // Enregistre tous les raccourcis auprès de la nouvelle implémentation, en réinitialisant les invalides
    let reset_bindings = register_all_shortcuts_for_implementation(&app, new_impl);

    // Émet un événement pour signaler le changement au front
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "keyboard_implementation",
            "value": implementation,
            "reset_bindings": reset_bindings
        }),
    );

    info!("Keyboard implementation switched to {:?}", new_impl);

    Ok(ImplementationChangeResult {
        success: true,
        reset_bindings,
    })
}

/// Renvoie l'implémentation clavier actuelle
#[tauri::command]
#[specta::specta]
pub fn get_keyboard_implementation(app: AppHandle) -> String {
    let settings = settings::get_settings(&app);
    match settings.keyboard_implementation {
        KeyboardImplementation::Tauri => "tauri".to_string(),
        KeyboardImplementation::KeyboardHook => "keyboard_hook".to_string(),
        KeyboardImplementation::None => "none".to_string(),
    }
}

// ============================================================================
// Fonctions de validation
// ============================================================================

/// Valide un raccourci pour une implémentation donnée
fn validate_shortcut_for_implementation(
    raw: &str,
    implementation: KeyboardImplementation,
) -> Result<(), String> {
    match implementation {
        KeyboardImplementation::Tauri => tauri_impl::validate_shortcut(raw),
        KeyboardImplementation::KeyboardHook => keyboard_hook::validate_shortcut(raw),
        KeyboardImplementation::None => Ok(()),
    }
}

/// Convertit une chaîne d'implémentation clavier en valeur de l'enum
fn parse_keyboard_implementation(s: &str) -> KeyboardImplementation {
    match s {
        "tauri" => KeyboardImplementation::Tauri,
        "keyboard_hook" => KeyboardImplementation::KeyboardHook,
        "none" => KeyboardImplementation::None,
        other => {
            warn!(
                "Invalid keyboard implementation '{}', defaulting to tauri",
                other
            );
            KeyboardImplementation::Tauri
        }
    }
}

/// Désenregistre tous les raccourcis de l'implémentation actuelle
fn unregister_all_shortcuts(app: &AppHandle, implementation: KeyboardImplementation) {
    let bindings = settings::get_bindings(app);

    for (id, binding) in bindings {
        // Saute le raccourci d'annulation, qui est enregistré dynamiquement
        if id == "cancel" {
            continue;
        }

        let result = match implementation {
            KeyboardImplementation::Tauri => tauri_impl::unregister_shortcut(app, binding),
            KeyboardImplementation::KeyboardHook => {
                keyboard_hook::unregister_shortcut(app, binding)
            }
            KeyboardImplementation::None => Ok(()),
        };

        if let Err(e) = result {
            warn!(
                "Failed to unregister shortcut '{}' during switch: {}",
                id, e
            );
        }
    }
}

/// Enregistre tous les raccourcis pour une implémentation donnée, en validant et en réinitialisant les invalides
fn register_all_shortcuts_for_implementation(
    app: &AppHandle,
    implementation: KeyboardImplementation,
) -> Vec<String> {
    let mut reset_bindings = Vec::new();
    let default_bindings = settings::get_default_settings().bindings;
    let mut current_settings = settings::get_settings(app);

    for (id, default_binding) in &default_bindings {
        if !binding_is_active(id, &current_settings) {
            continue;
        }

        let mut binding = current_settings
            .bindings
            .get(id)
            .cloned()
            .unwrap_or_else(|| default_binding.clone());

        // Valide le raccourci pour l'implémentation cible
        if let Err(e) =
            validate_shortcut_for_implementation(&binding.current_binding, implementation)
        {
            info!(
                "Shortcut '{}' ({}) is invalid for {:?}: {}. Resetting to default.",
                id, binding.current_binding, implementation, e
            );

            // Remet la valeur par défaut
            binding.current_binding = default_binding.current_binding.clone();
            current_settings
                .bindings
                .insert(id.clone(), binding.clone());
            reset_bindings.push(id.clone());
        }

        // Enregistre auprès de l'implémentation adaptée
        let result = match implementation {
            KeyboardImplementation::Tauri => tauri_impl::register_shortcut(app, binding),
            KeyboardImplementation::KeyboardHook => keyboard_hook::register_shortcut(app, binding),
            KeyboardImplementation::None => Ok(()),
        };

        if let Err(e) = result {
            error!(
                "Failed to register shortcut '{}' for {:?}: {}",
                id, implementation, e
            );
        }
    }

    // Enregistre les réglages si des raccourcis ont été réinitialisés
    if !reset_bindings.is_empty() {
        settings::write_settings(app, current_settings);
    }

    reset_bindings
}

/// Initialise le hook clavier s'il ne l'est pas déjà, avec retour arrière en cas d'échec
fn initialize_keyboard_hook_with_rollback(app: &AppHandle) -> Result<bool, String> {
    if app
        .try_state::<keyboard_hook::KeyboardHookState>()
        .is_some()
    {
        return Ok(false); // Déjà initialisé, l'appelant doit continuer
    }

    if let Err(e) = keyboard_hook::init_shortcuts(app) {
        error!("Failed to initialize the keyboard hook: {}", e);
        // Retour arrière vers Tauri
        let mut settings = settings::get_settings(app);
        settings.keyboard_implementation = KeyboardImplementation::Tauri;
        settings::write_settings(app, settings);
        tauri_impl::init_shortcuts(app);
        return Err(
            "Les raccourcis clavier n'ont pas pu démarrer. Voice est repassé sur la capture de secours du clavier."
                .to_string(),
        );
    }

    // init_shortcuts a déjà enregistré les raccourcis
    Ok(true)
}

// ============================================================================
// Commandes des réglages généraux
// ============================================================================

#[tauri::command]
#[specta::specta]
pub fn change_shortcut_activation_setting(
    app: AppHandle,
    activation: ShortcutActivation,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.shortcut_activation = activation;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_hold_threshold_ms_setting(app: AppHandle, ms: u64) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.hold_threshold_ms = ms;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_audio_feedback_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.audio_feedback = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_audio_feedback_volume_setting(app: AppHandle, volume: f32) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.audio_feedback_volume = volume;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_sound_theme_setting(app: AppHandle, theme: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match theme.as_str() {
        "marimba" => SoundTheme::Marimba,
        "pop" => SoundTheme::Pop,
        "custom" => SoundTheme::Custom,
        other => {
            warn!("Invalid sound theme '{}', defaulting to marimba", other);
            SoundTheme::Marimba
        }
    };
    settings.sound_theme = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_theme_setting(app: AppHandle, theme: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match theme.as_str() {
        "system" => Theme::System,
        "light" => Theme::Light,
        "dark" => Theme::Dark,
        other => {
            warn!("Invalid theme '{}', defaulting to system", other);
            Theme::System
        }
    };
    settings.theme = parsed;
    settings::write_settings(&app, settings);
    apply_window_theme(&app, parsed);
    // Prévient les autres webviews (la barre d'enregistrement) pour qu'elles
    // réappliquent la palette en direct : elles posent `data-theme` sur leur propre
    // document et ne voient pas celui-ci.
    let _ = app.emit("theme-changed", parsed);
    Ok(())
}

/// Applique le réglage d'apparence au cadre natif de la fenêtre (barre de titre), que
/// le `data-theme` CSS ne peut pas atteindre. `System` retire la valeur imposée pour
/// que la fenêtre suive le système. À appeler au démarrage et à chaque changement du
/// réglage, pour garder la barre de titre synchronisée avec la palette de l'app.
///
/// Sous Windows, seule la barre de titre est concernée.
pub fn apply_window_theme(app: &AppHandle, theme: Theme) {
    let window_theme = match theme {
        Theme::System => None,
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
    };
    if let Some(window) = app.get_webview_window("main") {
        if let Err(e) = window.set_theme(window_theme) {
            warn!("Failed to apply window theme: {}", e);
        }
    }
}

#[tauri::command]
#[specta::specta]
pub fn change_translate_to_english_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.translate_to_english = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_selected_language_setting(app: AppHandle, language: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.selected_language = language.clone();
    settings::write_settings(&app, settings);
    tray::update_tray_menu(&app);

    // La zone de notification peut aussi le changer ; on garde la fenêtre des réglages synchronisée.
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "selected_language",
            "value": language
        }),
    );
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_spoken_languages_setting(
    app: AppHandle,
    languages: Vec<String>,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.spoken_languages = languages;
    settings::write_settings(&app, settings);
    tray::update_tray_menu(&app);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_overlay_position_setting(app: AppHandle, position: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match position.as_str() {
        // "none" est retiré (la visibilité relève désormais de overlay_style) ; on ramène les
        // anciens appelants sur Bottom au lieu d'avertir.
        "none" | "bottom" => OverlayPosition::Bottom,
        "top" => OverlayPosition::Top,
        other => {
            warn!("Invalid overlay position '{}', defaulting to bottom", other);
            OverlayPosition::Bottom
        }
    };
    settings.overlay_position = parsed;
    settings::write_settings(&app, settings);

    // L'affichage même de la barre relève désormais de overlay_style ; la position ne
    // fait que basculer entre Top et Bottom, donc le cache « barre activée » n'est pas touché ici.
    // Met à jour la position de la barre sans recréer la fenêtre
    crate::utils::update_overlay_position(&app);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_overlay_style_setting(app: AppHandle, style: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match style.as_str() {
        "none" => OverlayStyle::None,
        "minimal" => OverlayStyle::Minimal,
        "live" => OverlayStyle::Live,
        other => {
            warn!("Invalid overlay style '{}', defaulting to minimal", other);
            OverlayStyle::Minimal
        }
    };
    settings.overlay_style = parsed;
    settings::write_settings(&app, settings);

    // Garde synchronisé le drapeau « barre activée » en cache, pour qu'emit_levels
    // arrête (ou reprenne) l'émission au prochain callback audio.
    crate::overlay::update_overlay_enabled_cache(parsed != OverlayStyle::None);

    // Repositionne au cas où la fenêtre doive se recentrer pour le nouveau style.
    crate::utils::update_overlay_position(&app);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_debug_mode_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.debug_mode = enabled;
    settings::write_settings(&app, settings);

    // Garde la diffusion des journaux vers la webview synchronisée : la visionneuse de
    // journal en direct n'existe qu'en mode débogage, donc les journaux ne sont transmis
    // au front que tant qu'il est actif.
    crate::WEBVIEW_LOG_STREAMING.store(enabled, std::sync::atomic::Ordering::Relaxed);

    // Émet un événement pour signaler au front le changement du mode débogage
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "debug_mode",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_start_hidden_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.start_hidden = enabled;
    settings::write_settings(&app, settings);

    // Prévient le front
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "start_hidden",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_autostart_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.autostart_enabled = enabled;
    settings::write_settings(&app, settings);

    // Applique immédiatement le réglage de démarrage automatique
    crate::autostart::apply_autostart(&app, enabled);

    // Prévient le front
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "autostart_enabled",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_update_checks_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    if settings::update_checks_forced_disabled() {
        return Err(
            "Voice ne recherche pas de mises à jour : elles se font uniquement à ta demande".into(),
        );
    }

    let mut settings = settings::get_settings(&app);
    settings.update_checks_enabled = enabled;
    settings::write_settings(&app, settings);

    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "update_checks_enabled",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_show_whats_new_on_update_setting(
    app: AppHandle,
    enabled: bool,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.show_whats_new_on_update = enabled;
    settings::write_settings(&app, settings);

    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "show_whats_new_on_update",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_whats_new_last_seen_version_setting(
    app: AppHandle,
    version: String,
) -> Result<(), String> {
    let version = version.trim().to_string();
    let mut settings = settings::get_settings(&app);
    settings.whats_new_last_seen_version = version.clone();
    settings::write_settings(&app, settings);

    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "whats_new_last_seen_version",
            "value": version
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn update_custom_words(app: AppHandle, words: Vec<String>) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.custom_words = words;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_word_correction_threshold_setting(
    app: AppHandle,
    threshold: f64,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.word_correction_threshold = threshold;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_language_detection_setting(
    app: AppHandle,
    mode: LanguageDetectionMode,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.language_detection = mode;
    settings::write_settings(&app, settings);
    tray::update_tray_menu(&app);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_language_detection_window_setting(app: AppHandle, secs: u32) -> Result<(), String> {
    let (min, max) = settings::LANGUAGE_DETECTION_WINDOW_SECS.into_inner();
    let mut settings = settings::get_settings(&app);
    settings.language_detection_window_secs = secs.clamp(min, max);
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_extra_recording_buffer_setting(app: AppHandle, ms: u64) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.extra_recording_buffer_ms = ms;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_paste_delay_ms_setting(app: AppHandle, ms: u64) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.paste_delay_ms = ms;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_paste_delay_after_ms_setting(app: AppHandle, ms: u64) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.paste_delay_after_ms = ms;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_reliable_paste_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.reliable_paste = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_paste_method_setting(app: AppHandle, method: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match method.as_str() {
        "ctrl_v" => PasteMethod::CtrlV,
        "direct" => PasteMethod::Direct,
        "none" => PasteMethod::None,
        "shift_insert" => PasteMethod::ShiftInsert,
        "ctrl_shift_v" => PasteMethod::CtrlShiftV,
        "external_script" => PasteMethod::ExternalScript,
        other => {
            warn!("Invalid paste method '{}', defaulting to ctrl_v", other);
            PasteMethod::CtrlV
        }
    };
    settings.paste_method = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_external_script_path_setting(
    app: AppHandle,
    path: Option<String>,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.external_script_path = path;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_clipboard_handling_setting(app: AppHandle, handling: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match handling.as_str() {
        "dont_modify" => ClipboardHandling::DontModify,
        "copy_to_clipboard" => ClipboardHandling::CopyToClipboard,
        other => {
            warn!(
                "Invalid clipboard handling '{}', defaulting to dont_modify",
                other
            );
            ClipboardHandling::DontModify
        }
    };
    settings.clipboard_handling = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_auto_submit_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.auto_submit = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_auto_submit_key_setting(app: AppHandle, key: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match key.as_str() {
        "enter" => AutoSubmitKey::Enter,
        "ctrl_enter" => AutoSubmitKey::CtrlEnter,
        "cmd_enter" => AutoSubmitKey::CmdEnter,
        other => {
            warn!("Invalid auto submit key '{}', defaulting to enter", other);
            AutoSubmitKey::Enter
        }
    };
    settings.auto_submit_key = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.post_process_enabled = enabled;
    settings::write_settings(&app, settings.clone());

    // Voice : le raccourci de post-traitement est retiré (`binding_is_active`).
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_experimental_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.experimental_enabled = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_mute_while_recording_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.mute_while_recording = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_append_trailing_space_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.append_trailing_space = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_lazy_stream_close_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.lazy_stream_close = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_vad_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.vad_enabled = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_long_form_chunking_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.long_form_chunking = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn change_vad_backend_setting(app: AppHandle, backend: VadBackend) -> Result<(), String> {
    if settings::get_settings(&app).vad_backend == backend {
        return Ok(());
    }

    // Construit ou remplace le détecteur et, si nécessaire, rouvre cpal hors du thread
    // de la webview. N'enregistre qu'après la réussite du changement à l'exécution,
    // pour qu'un changement refusé en cours ou une réouverture du micro échouée
    // revienne proprement en arrière.
    let manager = app
        .state::<std::sync::Arc<crate::managers::audio::AudioRecordingManager>>()
        .inner()
        .clone();
    tokio::task::spawn_blocking(move || manager.update_vad_backend(backend))
        .await
        .map_err(|e| format!("La tâche audio s'est interrompue : {e}"))?
        .map_err(|e| format!("Impossible de changer la détection de la voix : {e}"))?;

    let mut current_settings = settings::get_settings(&app);
    current_settings.vad_backend = backend;
    settings::write_settings(&app, current_settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_filler_word_removal_enabled_setting(
    app: AppHandle,
    enabled: bool,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.filler_word_removal_enabled = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_chinese_script_setting(app: AppHandle, script: ChineseScript) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.chinese_script = script;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_app_language_setting(app: AppHandle, language: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.app_language = language.clone();
    // Voice : l'interface reste en français, quoi que demande le front.
    crate::voice::policy::enforce(&mut settings);
    settings::write_settings(&app, settings);

    // Rafraîchit le menu de la zone de notification avec la nouvelle langue
    tray::update_tray_menu(&app);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_show_tray_icon_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.show_tray_icon = enabled;
    settings::write_settings(&app, settings);

    // Applique le changement immédiatement
    tray::set_tray_visibility(&app, enabled);

    Ok(())
}

/// Enregistre les réglages d'accélérateur et fait recharger le prochain modèle utilisé avec eux.
/// La transcription en cours, s'il y en a une, garde son moteur actuel.
fn save_accelerator_and_reload_next_use(app: &AppHandle, s: settings::AppSettings) {
    settings::write_settings(app, s);

    let tm = app.state::<std::sync::Arc<crate::managers::transcription::TranscriptionManager>>();
    tm.reload_model_on_next_use();
}

#[tauri::command]
#[specta::specta]
pub fn change_transcribe_accelerator_setting(
    app: AppHandle,
    accelerator: settings::TranscribeAcceleratorSetting,
) -> Result<(), String> {
    let mut s = settings::get_settings(&app);
    s.transcribe_accelerator = accelerator;
    save_accelerator_and_reload_next_use(&app, s);
    app.state::<std::sync::Arc<crate::managers::transcription::TranscriptionManager>>()
        .retry_transcribe_gpu("the transcribe.cpp accelerator setting changed");
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_transcribe_gpu_device(app: AppHandle, device: Option<String>) -> Result<(), String> {
    let mut s = settings::get_settings(&app);
    s.transcribe_gpu_device = device;
    save_accelerator_and_reload_next_use(&app, s);
    app.state::<std::sync::Arc<crate::managers::transcription::TranscriptionManager>>()
        .retry_transcribe_gpu("the transcribe.cpp GPU device setting changed");
    Ok(())
}

/// Renvoie les accélérateurs et périphériques GPU disponibles pour ce build.
///
/// Le coût du premier appel vient surtout de l'énumération des périphériques GPU par
/// le backend Metal/Vulkan de transcribe.cpp, qui charge des bibliothèques
/// dynamiques et sonde le matériel. On l'exécute sur le pool bloquant pour que le
/// thread de la webview reste réactif. Voir aussi le préchauffage au démarrage dans `lib.rs`.
#[tauri::command]
#[specta::specta]
pub async fn get_available_accelerators(
    app: AppHandle,
) -> crate::managers::transcription::AvailableAccelerators {
    tauri::async_runtime::spawn_blocking(move || {
        let tm =
            app.state::<std::sync::Arc<crate::managers::transcription::TranscriptionManager>>();
        crate::managers::transcription::get_available_accelerators(&tm)
    })
    .await
    .expect("get_available_accelerators panicked")
}

#[cfg(test)]
mod tests {
    use tauri_plugin_global_shortcut::Shortcut;
    use voice_keys::Hotkey;

    #[test]
    fn compound_shortcut_keys_parse_on_both_backends() {
        for key in [
            "scrolllock",
            "capslock",
            "numlock",
            "pageup",
            "pagedown",
            "printscreen",
        ] {
            assert!(key.parse::<Shortcut>().is_ok(), "Tauri rejected {key}");
            assert!(key.parse::<Hotkey>().is_ok(), "voice-keys rejected {key}");
        }
    }
}
