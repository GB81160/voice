//! Implémentation des raccourcis par global-shortcut de Tauri
//!
//! Ce module fournit les raccourcis à l'aide du plugin global-shortcut intégré
//! à Tauri.

use log::{debug, error, warn};
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::settings::{self, ShortcutBinding};
use crate::voice::shortcuts::messages;

use super::handler::handle_shortcut_event;

/// Initialise les raccourcis avec le plugin global-shortcut de Tauri
pub fn init_shortcuts(app: &AppHandle) {
    let default_bindings = settings::get_default_settings().bindings;
    let user_settings = settings::load_or_create_app_settings(app);

    // Enregistre tous les raccourcis par défaut, en appliquant les personnalisations de l'utilisateur
    for (id, default_binding) in default_bindings {
        if !super::binding_is_active(&id, &user_settings) {
            continue;
        }
        let binding = user_settings
            .bindings
            .get(&id)
            .cloned()
            .unwrap_or(default_binding);

        if let Err(e) = register_shortcut(app, binding) {
            error!("Failed to register shortcut {} during init: {}", id, e);
        }
    }
}

/// Valide une chaîne de raccourci pour l'implémentation global-shortcut de Tauri.
/// Tauri exige au moins une touche autre qu'un modificateur et ne prend pas en charge la touche fn.
pub fn validate_shortcut(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err(messages::EMPTY.into());
    }

    let modifiers = [
        "ctrl", "control", "shift", "alt", "option", "meta", "command", "cmd", "super", "win",
        "windows",
    ];

    // Vérifie la présence de la touche fn, que Tauri ne prend pas en charge
    let parts: Vec<String> = raw.split('+').map(|p| p.trim().to_lowercase()).collect();
    for part in &parts {
        if part == "fn" || part == "function" {
            return Err(messages::FN_KEY.into());
        }
    }

    // Vérifie la présence d'au moins une touche autre qu'un modificateur
    let has_non_modifier = parts.iter().any(|part| !modifiers.contains(&part.as_str()));

    if !has_non_modifier {
        return Err(messages::NEEDS_MAIN_KEY.into());
    }

    // Le contrôle de nom ci-dessus laisse passer les modificateurs latéralisés comme
    // `option_left`, que l'enregistreur voice-keys sauvegarde mais que l'analyseur
    // d'accélérateurs refuse. On analyse ici pour qu'un raccourci repris de voice-keys
    // soit remis à sa valeur par défaut au lieu d'échouer à l'enregistrement.
    raw.parse::<Shortcut>().map(|_| ()).map_err(|e| {
        debug!("Failed to parse shortcut '{}': {}", raw, e);
        messages::unrecognized(raw)
    })
}

/// Enregistre un raccourci avec le plugin global-shortcut de Tauri
pub fn register_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    // Valide selon les exigences de Tauri
    if let Err(e) = validate_shortcut(&binding.current_binding) {
        warn!(
            "register_tauri_shortcut validation error for binding '{}': {}",
            binding.current_binding, e
        );
        return Err(e);
    }

    // Analyse le raccourci et renvoie une erreur en cas d'échec
    let shortcut = match binding.current_binding.parse::<Shortcut>() {
        Ok(s) => s,
        Err(e) => {
            error!(
                "register_tauri_shortcut parse error: Failed to parse shortcut '{}': {}",
                binding.current_binding, e
            );
            return Err(messages::unrecognized(&binding.current_binding));
        }
    };

    // Empêche les enregistrements en double, qui se masqueraient l'un l'autre sans bruit
    if app.global_shortcut().is_registered(shortcut) {
        warn!(
            "register_tauri_shortcut duplicate error: Shortcut '{}' is already in use",
            binding.current_binding
        );
        return Err(messages::ALREADY_IN_USE.into());
    }

    // Clone binding.id pour l'utiliser dans la closure
    let binding_id_for_closure = binding.id.clone();

    app.global_shortcut()
        .on_shortcut(shortcut, move |app_handle, scut, event| {
            if scut == &shortcut {
                let shortcut_string = scut.into_string();
                let is_pressed = event.state == ShortcutState::Pressed;
                // Reprend la ligne de journal des événements voice-keys ; le préfixe distinct
                // permet de savoir quel backend a déclenché un raccourci
                // (par exemple pour diagnostiquer le repli Secure Input)
                debug!(
                    "tauri global-shortcut event: binding={}, shortcut={}, state={:?}",
                    binding_id_for_closure, shortcut_string, event.state
                );
                handle_shortcut_event(
                    app_handle,
                    &binding_id_for_closure,
                    &shortcut_string,
                    is_pressed,
                );
            }
        })
        .map_err(|e| {
            error!(
                "register_tauri_shortcut registration error: Couldn't register shortcut '{}': {}",
                binding.current_binding, e
            );
            messages::REFUSED_BY_WINDOWS.to_owned()
        })?;

    Ok(())
}

/// Désenregistre un raccourci du plugin global-shortcut de Tauri
pub fn unregister_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let shortcut = match binding.current_binding.parse::<Shortcut>() {
        Ok(s) => s,
        Err(e) => {
            let error_msg = format!(
                "Failed to parse shortcut '{}' for unregistration: {}",
                binding.current_binding, e
            );
            error!("unregister_tauri_shortcut parse error: {}", error_msg);
            return Err(error_msg);
        }
    };

    app.global_shortcut().unregister(shortcut).map_err(|e| {
        let error_msg = format!(
            "Failed to unregister shortcut '{}': {}",
            binding.current_binding, e
        );
        error!("unregister_tauri_shortcut error: {}", error_msg);
        error_msg
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_shortcut;

    #[test]
    fn rejects_side_specific_modifiers_the_parser_cannot_register() {
        for raw in ["option_left+space", "ctrl_right+space"] {
            assert!(validate_shortcut(raw).is_err(), "{raw} should be rejected");
        }
    }

    #[test]
    fn accepts_the_default_shortcuts() {
        for raw in [
            "option+space",
            "option+shift+space",
            "ctrl+space",
            "ctrl+shift+space",
            "ctrl+alt+space",
            "ctrl+alt+shift+space",
            "alt+space",
            "escape",
        ] {
            assert_eq!(validate_shortcut(raw), Ok(()), "{raw} should be accepted");
        }
    }
}
