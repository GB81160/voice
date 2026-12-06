//! transcribe.cpp dans le processus même de l'app, pour les petits modèles
//! uniquement CPU : Silero VAD et le détecteur de langue parlée. Tout ce qui peut
//! toucher un GPU tourne plutôt dans le worker du moteur (`engine_supervisor`).

use anyhow::Result;
use std::path::Path;
use std::sync::OnceLock;

use transcribe_cpp::BackendMask;

/// Enregistre les backends CPU de transcribe.cpp une fois par processus. Le masque
/// autorisé est figé au premier enregistrement : il ne doit donc jamais inclure de GPU ici.
pub(crate) fn init_cpu_backends() -> Result<()> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        // Redirige les diagnostics natifs et ggml vers le journal de l'app ; doit précéder
        // tout appel natif.
        transcribe_cpp::init_logging();
        transcribe_cpp::init_backends_with(None::<&Path>, BackendMask::CPU)
            .map_err(|e| e.to_string())
    })
    .clone()
    .map_err(|e| anyhow::anyhow!("Failed to initialize transcribe.cpp CPU backend: {e}"))
}
