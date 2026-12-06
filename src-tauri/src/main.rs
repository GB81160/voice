// Empêche l'ouverture d'une fenêtre console supplémentaire sous Windows en release, NE PAS SUPPRIMER !
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clap::Parser;
use voice_app_lib::CliArgs;

fn main() {
    // Évite les plantages des couches de superposition et de capture (ticket amont
    // #2049). Défini avant l'initialisation du backend, en préservant les réglages
    // imposés par l'utilisateur.
    if std::env::var_os("VK_LOADER_LAYERS_DISABLE").is_none()
        && !voice_app_lib::env_flag_enabled("VOICE_KEEP_VULKAN_IMPLICIT_LAYERS")
    {
        std::env::set_var("VK_LOADER_LAYERS_DISABLE", "~implicit~");
    }

    // Worker de transcription : exécute transcribe.cpp de façon isolée et ne touche
    // jamais à Tauri, à la CLI ni à la gestion single-instance. Vérifié après la
    // configuration de l'environnement ci-dessus, pour que le worker en hérite (par
    // exemple la désactivation de la couche Vulkan).
    if voice_app_lib::engine_supervisor::is_worker_invocation() {
        std::process::exit(voice_app_lib::engine_supervisor::run_worker());
    }

    // Désigne le runtime WebView2 si son enregistrement est incohérent (sinon Tauri
    // refuse d'ouvrir l'interface alors que le runtime est présent).
    voice_app_lib::webview_runtime::ensure_discoverable();

    let cli_args = CliArgs::parse();
    voice_app_lib::run(cli_args)
}
