//! Test du micro hors dictée (premier lancement, réglages) : ouvre le
//! micro, transforme ce qu'il entend en le même spectre `mic-level` que la
//! barre, et jette l'audio. Rien n'est gardé en mémoire au-delà d'une
//! fenêtre du visualiseur, et rien n'est écrit sur le disque.
//!
//! Il ouvre son propre enregistreur plutôt que celui de la dictée, pour qu'un test ne
//! perturbe jamais le flux d'une dictée (Windows partage le périphérique entre les deux).
#![warn(clippy::pedantic)]

use crate::audio_toolkit::audio::AudioVisualiser;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use voice_recorder::{AudioChunk, Recorder, RecorderConfig, Sink};

/// Événement qui porte les niveaux du spectre, partagé avec la barre.
pub const EVENT: &str = "mic-level";
/// Fenêtre qui affiche le test.
const MAIN_WINDOW: &str = "main";
/// Durée maximale du test : le micro se ferme même si la page oublie de l'arrêter.
pub const MAX_DURATION: Duration = Duration::from_mins(2);
/// Même spectre que la barre (`audio_toolkit::audio::sink`).
const WINDOW: usize = 512;
const BUCKETS: usize = 16;
const SAMPLE_RATE: u32 = 16_000;
/// Environ 30 mises à jour par seconde, comme la barre.
const EMIT_EVERY: Duration = Duration::from_millis(33);

#[derive(Debug, thiserror::Error)]
pub enum MicTestError {
    #[error("le micro n'a pas pu s'ouvrir : {0}")]
    Open(String),
    #[error("le test du micro n'a pas pu démarrer : {0}")]
    Start(String),
}

/// L'id du périphérique à ouvrir pour `requested` : `None` (celui par défaut du système) pour aucun
/// choix, « Default » ou un périphérique inconnu ; sinon l'id du périphérique
/// dont l'id ou le nom est `requested`. `devices` sont des paires `(id, name)`.
#[must_use]
pub fn resolve_device(requested: Option<&str>, devices: &[(String, String)]) -> Option<String> {
    let requested = requested?.trim();
    if requested.is_empty() || requested.eq_ignore_ascii_case("default") {
        return None;
    }
    devices
        .iter()
        .find(|(id, name)| id == requested || name == requested)
        .map(|(id, _)| id.clone())
}

/// Récepteur qui ne fait que calculer les niveaux.
struct LevelSink {
    app: AppHandle,
    visualizer: AudioVisualiser,
    last_emit: Option<Instant>,
}

impl Sink for LevelSink {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        let real = chunk.valid_frames * usize::from(chunk.channels);
        let Some(samples) = chunk.samples.get(..real) else {
            return;
        };
        let Some(levels) = self.visualizer.feed(samples) else {
            return;
        };
        let now = Instant::now();
        if self
            .last_emit
            .is_some_and(|last| now.duration_since(last) < EMIT_EVERY)
        {
            return;
        }
        self.last_emit = Some(now);
        let _ = self.app.emit_to(MAIN_WINDOW, EVENT, levels);
    }
}

/// État Tauri : le test en cours, s'il y en a un.
#[derive(Default)]
pub struct MicTest {
    recorder: Mutex<Option<Recorder<LevelSink>>>,
    /// Incrémenté par chaque démarrage et chaque arrêt, pour qu'un délai expiré périmé n'arrête rien.
    generation: AtomicU64,
}

impl MicTest {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Recorder<LevelSink>>> {
        self.recorder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Arrête le test et ferme le micro. Ne fait rien sans test.
    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let recorder = self.slot().take();
        if let Some(recorder) = recorder {
            let _ = recorder.stop();
            if let Err(error) = recorder.close() {
                tracing::debug!(%error, "fermeture du micro de test");
            }
            tracing::info!("test du micro arrêté");
        }
    }
}

/// Démarre un test sur `device` (un nom ou un id de la liste des micros, `None`
/// pour celui par défaut), en remplaçant un test en cours. Bloquant : ouvre un périphérique.
///
/// # Errors
/// Quand le micro ne peut pas être ouvert ou démarré.
pub fn start(app: &AppHandle, device: Option<&str>) -> Result<(), MicTestError> {
    let Some(state) = app.try_state::<MicTest>() else {
        return Ok(());
    };
    state.stop();
    let devices: Vec<(String, String)> = voice_recorder::list_input_devices().map_or_else(
        |_| Vec::new(),
        |list| list.into_iter().map(|d| (d.id, d.name)).collect(),
    );
    let config = RecorderConfig {
        device: resolve_device(device, &devices),
        frames_per_chunk: Some(WINDOW),
        ..RecorderConfig::speech()
    };
    let recorder = Recorder::open(config).map_err(|error| MicTestError::Open(error.to_string()))?;
    let sink = LevelSink {
        app: app.clone(),
        visualizer: AudioVisualiser::new(SAMPLE_RATE, WINDOW, BUCKETS, 400.0, 4000.0),
        last_emit: None,
    };
    recorder
        .start(sink)
        .map_err(|error| MicTestError::Start(error.to_string()))?;
    let generation = {
        let mut slot = state.slot();
        // Un démarrage concurrent a pu remplir l'emplacement entre-temps : garder le nôtre.
        if let Some(previous) = slot.replace(recorder) {
            let _ = previous.stop();
            let _ = previous.close();
        }
        state.generation.fetch_add(1, Ordering::SeqCst) + 1
    };
    tracing::info!("test du micro démarré");

    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(MAX_DURATION).await;
        if let Some(state) = handle.try_state::<MicTest>() {
            if state.generation.load(Ordering::SeqCst) == generation {
                tracing::info!("test du micro arrêté après la durée maximale");
                state.stop();
            }
        }
    });
    Ok(())
}

/// Arrête le test en cours, s'il y en a un.
pub fn stop(app: &AppHandle) {
    if let Some(state) = app.try_state::<MicTest>() {
        state.stop();
    }
}

/// Conserve l'état ; à appeler une fois au démarrage.
pub fn init(app: &AppHandle) {
    app.manage(MicTest::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn devices() -> Vec<(String, String)> {
        vec![
            ("{0.0.1.0001}".to_owned(), "Micro USB".to_owned()),
            ("{0.0.1.0002}".to_owned(), "Casque".to_owned()),
        ]
    }

    #[test]
    fn no_choice_or_default_opens_the_system_default() {
        assert_eq!(resolve_device(None, &devices()), None);
        assert_eq!(resolve_device(Some("Default"), &devices()), None);
        assert_eq!(resolve_device(Some("default"), &devices()), None);
        assert_eq!(resolve_device(Some("  "), &devices()), None);
    }

    #[test]
    fn a_device_is_found_by_name_or_id() {
        assert_eq!(
            resolve_device(Some("Casque"), &devices()).as_deref(),
            Some("{0.0.1.0002}")
        );
        assert_eq!(
            resolve_device(Some("{0.0.1.0001}"), &devices()).as_deref(),
            Some("{0.0.1.0001}")
        );
    }

    #[test]
    fn an_unknown_device_falls_back_to_the_default() {
        assert_eq!(resolve_device(Some("Débranché"), &devices()), None);
    }
}
