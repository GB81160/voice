//! Le modèle de détection de la langue parlée, chargé sur CPU dans le processus de
//! l'app (comme Silero VAD) au premier besoin et déchargé avec le modèle de transcription.

use anyhow::Result;
use log::{debug, info};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, TryLockError};
use std::time::Instant;

use transcribe_cpp::{Backend, LangIdOptions, LangIdSession, Model, ModelOptions};

use super::Identified;
use crate::audio_toolkit::cpu_engine::init_cpu_backends;

#[derive(Default)]
pub struct LanguageDetector {
    // `LangIdSession` est Send mais pas Sync.
    loaded: Mutex<Option<Loaded>>,
    /// Un déchargement est en attente : il a trouvé un passage qui tenait le modèle,
    /// donc ce passage le libère dès qu'il lâche le verrou.
    unload_requested: AtomicBool,
}

struct Loaded {
    path: PathBuf,
    session: LangIdSession,
}

impl Loaded {
    fn open(path: &Path) -> Result<Self> {
        init_cpu_backends()?;
        let started = Instant::now();
        let model = Model::load_with(
            path,
            &ModelOptions {
                backend: Backend::Cpu,
                device: None,
                ..Default::default()
            },
        )
        .map_err(|e| anyhow::anyhow!("Failed to load the language detector: {e}"))?;
        // La session garde à elle seule le modèle natif en vie.
        let session = model
            .langid_session()
            .map_err(|e| anyhow::anyhow!("Model is not a language detector: {e}"))?;
        info!(
            "Loaded the language detector {} in {} ms",
            path.file_name().unwrap_or_default().to_string_lossy(),
            started.elapsed().as_millis()
        );
        Ok(Self {
            path: path.to_path_buf(),
            session,
        })
    }
}

impl LanguageDetector {
    /// Classe `allowed` (les étiquettes du détecteur) pour la parole mono 16 kHz
    /// `speech`, en chargeant d'abord le modèle situé à `path` s'il n'est pas chargé.
    pub fn identify(&self, path: &Path, speech: &[f32], allowed: &[String]) -> Result<Identified> {
        let result = self.run(path, speech, allowed);
        // Vérifié seulement après la libération du verrou : un déchargement qui l'a
        // trouvé pris a d'abord posté sa demande, donc elle ne peut pas être manquée ici.
        if self.unload_requested.load(Ordering::SeqCst) {
            self.unload();
        }
        result
    }

    fn run(&self, path: &Path, speech: &[f32], allowed: &[String]) -> Result<Identified> {
        let mut guard = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.as_ref().is_some_and(|l| l.path != path) {
            *guard = None;
        }
        let loaded = match &mut *guard {
            Some(loaded) => loaded,
            slot @ None => slot.insert(Loaded::open(path)?),
        };
        let started = Instant::now();
        let result = loaded.session.run(
            speech,
            &LangIdOptions {
                allowed: Some(allowed.to_vec()),
            },
        )?;
        Ok(Identified {
            candidates: result
                .candidates
                .into_iter()
                .map(|c| (c.code, c.p))
                .collect(),
            allowed_mass: result.allowed_mass,
            elapsed: started.elapsed(),
        })
    }

    /// N'attend jamais : un déchargement qui tombe en plein passage est effectué par
    /// ce passage à sa fin, donc décharger un modèle ne bloque jamais l'appelant (par
    /// exemple la boucle d'événements).
    pub fn unload(&self) {
        // Posté avant de tenter le verrou, pour qu'un passage qui le libère entre-temps
        // voie quand même la demande.
        self.unload_requested.store(true, Ordering::SeqCst);
        let mut loaded = match self.loaded.try_lock() {
            Ok(loaded) => loaded,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        self.unload_requested.store(false, Ordering::SeqCst);
        if loaded.take().is_some() {
            debug!("Language detector unloaded");
        }
    }
}
