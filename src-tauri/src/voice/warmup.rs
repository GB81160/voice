//! Préchauffage au lancement, pour que la première dictée ne paie pas le chargement.
//!
//! - Le détecteur de voix (Silero, CPU, environ 16 ms à créer) est chargé au
//!   lancement plutôt qu'au premier Ctrl+Win : il reste ensuite chargé, prêté à
//!   chaque enregistrement puis rendu.
//! - Le modèle de transcription (3,4 s pour Cohere au premier test) est chargé
//!   au lancement une fois le premier lancement terminé et un modèle choisi. Le
//!   surveillant d'inactivité le décharge après `model_unload_timeout` (10 min) ; le
//!   Ctrl+Win suivant le recharge à l'appui (`TranscribeAction::start`).
//!
//! - Les micros sont listés (sans capture) pour que la pile audio soit prête
//!   pour la première ouverture WASAPI.
//!
//! Le micro n'est pas ouvert ici : le voyant de micro de Windows doit être
//! éteint entre les dictées.

use std::sync::Arc;
use tauri::{AppHandle, Manager};

use crate::managers::audio::AudioRecordingManager;
use crate::managers::model::ModelManager;
use crate::managers::transcription::TranscriptionManager;

/// Indique si le modèle de transcription est chargé au lancement.
#[must_use]
pub fn should_preload_model(onboarding_completed: bool, selected_model: &str) -> bool {
    onboarding_completed && !selected_model.trim().is_empty()
}

/// Charge le détecteur de voix, puis le modèle de transcription quand il est
/// choisi, sur un thread d'arrière-plan.
pub fn at_startup(app: &AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("voice-warmup".into())
        .spawn(move || {
            if let Some(rm) = app.try_state::<Arc<AudioRecordingManager>>() {
                let started = std::time::Instant::now();
                match rm.preload_vad() {
                    Ok(()) => tracing::debug!(
                        ms = started.elapsed().as_millis(),
                        "détecteur de voix préchargé"
                    ),
                    Err(error) => tracing::warn!(%error, "détecteur de voix non préchargé"),
                }
            }

            // Liste les micros sans en ouvrir un (le voyant reste
            // éteint) : la pile audio dont la première ouverture WASAPI a besoin est alors
            // prête (mesuré : première ouverture en 29-31 ms au lieu de 37-40 ms).
            let started = std::time::Instant::now();
            match voice_recorder::list_input_devices() {
                Ok(devices) => tracing::debug!(
                    micros = devices.len(),
                    ms = started.elapsed().as_millis(),
                    "pile audio préparée"
                ),
                Err(error) => tracing::debug!(%error, "micros non listés"),
            }

            let settings = crate::settings::get_settings(&app);
            if !should_preload_model(settings.onboarding_completed, &settings.selected_model) {
                tracing::debug!("modèle de transcription non préchargé (premier lancement)");
                return;
            }
            let downloaded = app
                .try_state::<Arc<ModelManager>>()
                .is_some_and(|mm| mm.get_model_path(&settings.selected_model).is_ok());
            if !downloaded {
                tracing::debug!("modèle de transcription absent : pas de préchargement");
                return;
            }
            if let Some(tm) = app.try_state::<Arc<TranscriptionManager>>() {
                // Pas d'avis : un échec est signalé par la dictée suivante.
                if tm.initiate_model_load(false) {
                    tracing::info!("préchargement du modèle de transcription");
                }
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "préchargement impossible");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_loads_at_launch_only_after_the_first_launch_with_a_model() {
        assert!(should_preload_model(true, "cohere-transcribe"));
        assert!(!should_preload_model(false, "cohere-transcribe"));
        assert!(!should_preload_model(true, ""));
        assert!(!should_preload_model(true, "  "));
    }

    /// Mesure, sur le vrai micro par défaut, de quoi `appui_ecoute` est
    /// fait sur un chemin chaud (détecteur déjà chargé) : ouverture de WASAPI et
    /// premier bloc de 512 échantillons, cinq fois de suite. L'audio reste en
    /// mémoire. Lancer avec
    /// `cargo test --lib warm_microphone_latency -- --ignored --nocapture`.
    #[test]
    #[ignore = "matériel : ouvre le micro par défaut"]
    fn warm_microphone_latency() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        use voice_recorder::{AudioChunk, Channels, Recorder, RecorderConfig, Sink};

        struct First(Option<mpsc::Sender<Instant>>);
        impl Sink for First {
            fn process_chunk(&mut self, _chunk: AudioChunk<'_>) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(Instant::now());
                }
            }
        }

        let chunk: usize = std::env::var("VOICE_TEST_CHUNK")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(512);
        if std::env::var("VOICE_TEST_ENUM").is_ok() {
            let t = Instant::now();
            let n = voice_recorder::list_input_devices().map_or(0, |d| d.len());
            println!("énumération : {n} micros en {} ms", t.elapsed().as_millis());
        }
        for run in 1..=5 {
            let config = RecorderConfig {
                channels: Channels::MixToMono,
                frames_per_chunk: Some(chunk),
                ..RecorderConfig::speech()
            };
            let t0 = Instant::now();
            let recorder: Recorder<First> = Recorder::open(config).unwrap();
            let opened = t0.elapsed();
            let (tx, rx) = mpsc::channel();
            let started = Instant::now();
            assert!(recorder.start(First(Some(tx))).is_ok());
            let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let first_chunk = first.duration_since(started);
            let _ = recorder.stop();
            recorder.close().unwrap();
            println!(
                "essai {run} : ouverture {} ms, premier bloc {} ms, total {} ms",
                opened.as_millis(),
                first_chunk.as_millis(),
                first.duration_since(t0).as_millis()
            );
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}
