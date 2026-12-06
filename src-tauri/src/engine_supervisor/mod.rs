//! Isolation en processus de transcribe.cpp.
//!
//! Tout le code natif de transcribe.cpp (init des backends, énumération des
//! périphériques, chargement du modèle, inférence, streaming) tourne dans un
//! processus enfant : l'exécutable Voice relancé avec [`WORKER_FLAG`]. Une faute
//! du pilote GPU, un abandon sur `GGML_ASSERT` ou un blocage ne tue alors que le worker.
//!
//! [`EngineSupervisor`] est l'unique propriétaire de ce worker. Il charge et
//! décharge les modèles, lance et diffuse les transcriptions, les annule et
//! se rétablit après les plantages et les blocages (en réessayant dans un worker
//! CPU seul quand le GPU était en cause), si bien que le reste de l'app ne voit
//! jamais ni processus, ni redémarrage, ni repli. Un seul worker au plus détient
//! un modèle à la fois, et il vit exactement aussi longtemps que ce modèle : le
//! décharger rend toute sa mémoire CPU et GPU à l'OS. Lister les périphériques
//! de calcul peut lancer brièvement un second worker, sans modèle.
//!
//! Un worker CPU seul ([`CPU_ONLY_FLAG`]) limite transcribe.cpp à ses backends
//! CPU avant que le moindre backend soit enregistré : aucun code de pilote GPU
//! n'y tourne. Un pilote qui plante ou se bloque à l'initialisation ne peut donc
//! pas entraîner le repli CPU dans sa chute.
//!
//! - `protocol` : le protocole requête/réponse tramé entre les deux.
//! - `supervisor` : le côté parent ([`EngineSupervisor`]).
//! - `worker` : le processus enfant.

mod protocol;
mod supervisor;
mod worker;

pub use protocol::{DeviceInfo, DeviceSelector, LoadedInfo};
pub use supervisor::{
    CancelMark, EngineError, EngineSupervisor, Finalized, LoadSpec, StreamHandle, StreamProgress,
    Unloading,
};

/// Premier argument caché qui transforme l'exécutable en worker.
pub const WORKER_FLAG: &str = "--transcribe-worker";
/// Argument du worker : n'enregistrer que les backends CPU.
const CPU_ONLY_FLAG: &str = "--cpu-only";
const LOG_LEVEL_ENV: &str = "VOICE_TRANSCRIBE_WORKER_LOG";

/// Indique si ce processus a été lancé comme worker de transcription. Vérifié
/// dans `main` avant l'analyse de la ligne de commande, Tauri et l'instance unique.
pub fn is_worker_invocation() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == WORKER_FLAG)
}

/// Fait tourner le worker jusqu'à ce que le parent ferme son stdin. Renvoie le code de sortie.
pub fn run_worker() -> i32 {
    worker::run()
}
