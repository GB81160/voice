//! Gestion du lancement à l'ouverture de session (autostart), via tauri-plugin-autostart.

use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;

/// Applique la préférence de démarrage automatique de l'utilisateur.
///
/// Les erreurs sont journalisées plutôt que renvoyées : la préférence est réappliquée
/// à chaque lancement, donc un échec passager se corrige de lui-même et ne doit pas
/// bloquer le démarrage. Cela reprend le comportement antérieur, qui ignorait les
/// résultats de enable()/disable().
pub fn apply_autostart(app: &AppHandle, enabled: bool) {
    let manager = app.autolaunch();
    let result = if enabled {
        manager.enable()
    } else if manager.is_enabled().unwrap_or(true) {
        manager.disable()
    } else {
        // Rien à retirer : sur un PC neuf, l'entrée de démarrage n'existe pas encore
        // et disable() échouerait avec « fichier introuvable ».
        Ok(())
    };
    if let Err(e) = result {
        log::warn!(
            "Failed to apply autostart setting (enabled={}): {}",
            enabled,
            e
        );
    }
}
