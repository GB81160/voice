//! Lancement de `llama-server` comme processus enfant.
//!
//! Le serveur écoute uniquement sur 127.0.0.1, sur un port libre choisi au lancement,
//! sans fenêtre de console, sans interface web et sans accès réseau. Sous
//! Windows, l'enfant est placé dans un job object qui le tue quand Voice se ferme,
//! même après un plantage de Voice lui-même.

use super::LlmError;
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

/// Seule adresse sur laquelle le serveur peut écouter.
pub const HOST: &str = "127.0.0.1";
/// Périphérique Vulkan du GPU dédié (sur un PC qui a aussi un GPU intégré, celui-ci
/// est en général Vulkan1).
pub const DEVICE: &str = "Vulkan0";
/// Taille du contexte de l'unique slot : une dictée de 40 s fait environ 600 tokens
/// et le mode commande peut envoyer quelques pages.
pub const CONTEXT_SIZE: u32 = 8192;
/// Arguments de template qui coupent le raisonnement (LFM3 et K2 Horizon réfléchissent par
/// défaut, ce qui coûte des secondes par dictée).
pub const CHAT_TEMPLATE_KWARGS: &str = r#"{"enable_thinking":false}"#;

/// Ce dont un lancement du serveur a besoin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    pub binary: PathBuf,
    pub model: PathBuf,
    pub port: u16,
}

impl ServerConfig {
    /// Arguments de ligne de commande de `llama-server`.
    #[must_use]
    pub fn args(&self) -> Vec<String> {
        [
            "-m",
            &self.model.to_string_lossy(),
            "--host",
            HOST,
            "--port",
            &self.port.to_string(),
            "--device",
            DEVICE,
            "-ngl",
            "all",
            "-c",
            &CONTEXT_SIZE.to_string(),
            "-np",
            "1",
            "--jinja",
            "--chat-template-kwargs",
            CHAT_TEMPLATE_KWARGS,
            "--no-webui",
            "--offline",
            "--cache-ram",
            "0",
            "--log-disable",
        ]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect()
    }

    /// URL de base de l'API du serveur.
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://{HOST}:{}", self.port)
    }
}

/// Un port TCP libre sur 127.0.0.1, libéré aussitôt pour que le serveur le prenne.
///
/// # Errors
/// Quand aucun port ne peut être lié sur l'interface de bouclage.
pub fn free_port() -> Result<u16, LlmError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(LlmError::Spawn)?;
    let port = listener.local_addr().map_err(LlmError::Spawn)?.port();
    Ok(port)
}

/// Un processus serveur en marche. Le libérer tue le processus.
pub struct ServerProcess {
    child: Child,
    #[cfg(windows)]
    _job: Option<job::KillOnCloseJob>,
}

impl ServerProcess {
    /// Démarre `llama-server` avec `config`, sans fenêtre de console et
    /// avec sa sortie jetée (rien de ce qu'il affiche ne peut atteindre les logs de Voice).
    ///
    /// # Errors
    /// Quand le binaire ou le modèle manque, ou que le processus ne peut pas démarrer.
    pub fn spawn(config: &ServerConfig) -> Result<Self, LlmError> {
        if !config.binary.is_file() {
            return Err(LlmError::ServerMissing(config.binary.clone()));
        }
        if !config.model.is_file() {
            return Err(LlmError::ModelMissing(config.model.clone()));
        }
        let mut command = Command::new(&config.binary);
        command
            .args(config.args())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = config.binary.parent() {
            command.current_dir(dir);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            /// `CREATE_NO_WINDOW` de `processthreadsapi.h`.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let child = command.spawn().map_err(LlmError::Spawn)?;

        #[cfg(windows)]
        let job = match job::KillOnCloseJob::new().and_then(|job| job.assign(&child).map(|()| job))
        {
            Ok(job) => Some(job),
            Err(error) => {
                tracing::warn!(%error, "llama-server n'a pas pu être rattaché à un job Windows");
                None
            }
        };

        Ok(Self {
            child,
            #[cfg(windows)]
            _job: job,
        })
    }

    /// L'id du processus, pour le diagnostic.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// `Some(exit code)` une fois le processus terminé, `None` tant qu'il tourne.
    /// Une sortie sans code (processus tué) renvoie `-1`.
    pub fn exit_code(&mut self) -> Option<i32> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "état de llama-server illisible");
                Some(-1)
            }
        }
    }

    /// Tue le processus et récupère son statut de sortie.
    pub fn kill(&mut self) {
        if self.exit_code().is_some() {
            return;
        }
        if let Err(error) = self.child.kill() {
            tracing::warn!(%error, "arrêt de llama-server impossible");
        }
        let _ = self.child.wait();
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// Un job object dont les processus meurent quand son dernier handle se ferme, ce
    /// qui arrive quand Voice se ferme, quelle qu'en soit la raison.
    pub struct KillOnCloseJob(HANDLE);

    // SAFETY: un handle de job est un handle noyau, valide depuis n'importe quel thread ; il
    // n'est fermé qu'une fois, dans `Drop`.
    unsafe impl Send for KillOnCloseJob {}
    // SAFETY: comme ci-dessus ; les méthodes `&self` ne font que passer le handle à des
    // appels noyau sûrs entre threads.
    unsafe impl Sync for KillOnCloseJob {}

    impl KillOnCloseJob {
        pub fn new() -> windows::core::Result<Self> {
            // SAFETY: aucun attribut de sécurité et aucun nom ; le handle renvoyé
            // appartient à `Self` et est fermé dans `Drop`.
            let handle = unsafe { CreateJobObjectW(None, None)? };
            let job = Self(handle);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .unwrap_or(u32::MAX);
            // SAFETY: `info` est une JOBOBJECT_EXTENDED_LIMIT_INFORMATION valide de
            // `size` octets qui survit à l'appel.
            unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&info).cast(),
                    size,
                )?;
            }
            Ok(job)
        }

        pub fn assign(&self, child: &Child) -> windows::core::Result<()> {
            let process = HANDLE(child.as_raw_handle());
            // SAFETY: les deux handles sont valides pendant toute la durée de l'appel ;
            // `child` garde son handle de processus ouvert.
            unsafe { AssignProcessToJobObject(self.0, process) }
        }
    }

    impl Drop for KillOnCloseJob {
        fn drop(&mut self) {
            // SAFETY: le handle vient de CreateJobObjectW et il est fermé une seule fois.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServerConfig {
        ServerConfig {
            binary: PathBuf::from("llama-server.exe"),
            model: PathBuf::from("m.gguf"),
            port: 41234,
        }
    }

    fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    }

    #[test]
    fn the_server_listens_on_loopback_only() {
        let args = config().args();
        assert_eq!(value_after(&args, "--host"), Some("127.0.0.1"));
        assert_eq!(value_after(&args, "--port"), Some("41234"));
        assert_eq!(config().base_url(), "http://127.0.0.1:41234");
    }

    #[test]
    fn the_server_uses_the_dedicated_gpu_without_reasoning_or_network() {
        let args = config().args();
        assert_eq!(value_after(&args, "--device"), Some("Vulkan0"));
        assert_eq!(value_after(&args, "-ngl"), Some("all"));
        assert_eq!(value_after(&args, "-m"), Some("m.gguf"));
        assert_eq!(value_after(&args, "-np"), Some("1"));
        assert_eq!(
            value_after(&args, "--chat-template-kwargs"),
            Some(r#"{"enable_thinking":false}"#)
        );
        for flag in ["--no-webui", "--offline", "--log-disable", "--jinja"] {
            assert!(args.iter().any(|arg| arg == flag), "{flag} missing");
        }
        let kwargs: serde_json::Value = serde_json::from_str(CHAT_TEMPLATE_KWARGS).unwrap();
        assert_eq!(kwargs["enable_thinking"], false);
    }

    #[test]
    fn a_free_port_is_found_on_loopback() {
        let port = free_port().unwrap();
        assert!(port > 0);
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
    }

    #[test]
    fn missing_files_are_reported_before_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let missing_binary = ServerConfig {
            binary: dir.path().join("absent.exe"),
            ..config()
        };
        assert!(matches!(
            ServerProcess::spawn(&missing_binary),
            Err(LlmError::ServerMissing(_))
        ));
        let binary = dir.path().join("llama-server.exe");
        std::fs::write(&binary, b"").unwrap();
        let missing_model = ServerConfig {
            binary,
            model: dir.path().join("absent.gguf"),
            port: 1,
        };
        assert!(matches!(
            ServerProcess::spawn(&missing_model),
            Err(LlmError::ModelMissing(_))
        ));
    }
}
