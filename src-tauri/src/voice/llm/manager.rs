//! `LlmManager` : démarre, surveille et arrête le `llama-server` local.
//!
//! Le serveur est démarré à la demande (une dictée qui a besoin du nettoyage, le
//! mode commande, ou un préchauffage au début de l'enregistrement), tué après
//! [`IDLE_UNLOAD`] sans utilisation pour libérer la VRAM, redémarré après un plantage
//! (au plus [`MAX_RESTARTS`] fois par [`RESTART_WINDOW`]) et tué quand
//! Voice se ferme. Une requête attend d'abord un serveur en démarrage (chargement du modèle,
//! jusqu'à [`STARTUP_WAIT`]), puis reçoit son propre délai ; la dictée part
//! brute seulement quand le serveur échoue ou que la requête elle-même est trop lente.

use super::catalog::{self, SearchRoots};
use super::prompt::ChatMessage;
use super::server::{free_port, ServerConfig, ServerProcess};
use super::LlmError;
use crate::llm_client::LocalClient;
use serde::Serialize;
use specta::Type;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Inutilisé aussi longtemps, le serveur est tué (PRD §3).
pub const IDLE_UNLOAD: Duration = Duration::from_mins(10);
/// Au plus ce nombre de redémarrages automatiques…
pub const MAX_RESTARTS: usize = 3;
/// …dans cette fenêtre de temps, pour qu'un modèle qui ne peut pas se charger ne boucle pas sans fin.
pub const RESTART_WINDOW: Duration = Duration::from_secs(60);
/// Fréquence à laquelle le superviseur vérifie le processus.
const SUPERVISE_EVERY: Duration = Duration::from_millis(500);
/// Attente maximale d'un serveur en démarrage (chargement du modèle du disque vers la
/// VRAM, environ 10 s pour un modèle 8B) avant qu'une requête abandonne.
pub const STARTUP_WAIT: Duration = Duration::from_secs(15);
/// Pause entre deux sondes de santé pendant le chargement du modèle.
const HEALTH_POLL: Duration = Duration::from_millis(100);

/// Ce que l'interface affiche du LLM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum LlmState {
    /// Arrêté (jamais démarré, déchargé après inactivité, ou stoppé).
    Stopped,
    /// Processus démarré, modèle en chargement.
    Starting,
    /// Répond aux requêtes.
    Ready,
    /// Le dernier démarrage a échoué (fichier manquant, plantages répétés).
    Error,
}

/// État et modèle du LLM, pour l'interface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LlmStatus {
    pub state: LlmState,
    pub model_id: String,
    /// Explication en français d'une erreur, pour l'interface.
    pub message: Option<String>,
}

/// Décide si un serveur planté peut être redémarré.
#[derive(Debug, Default)]
pub struct RestartPolicy {
    crashes: VecDeque<Instant>,
}

impl RestartPolicy {
    /// Enregistre un plantage à `now` et dit s'il faut redémarrer.
    pub fn allow(&mut self, now: Instant) -> bool {
        while self
            .crashes
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= RESTART_WINDOW)
        {
            self.crashes.pop_front();
        }
        self.crashes.push_back(now);
        self.crashes.len() <= MAX_RESTARTS
    }
}

/// Indique si un serveur en marche et inutilisé doit être déchargé.
#[must_use]
pub fn should_unload(idle_for: Duration, in_flight: usize) -> bool {
    in_flight == 0 && idle_for >= IDLE_UNLOAD
}

struct Running {
    process: ServerProcess,
    client: LocalClient,
    model_id: String,
    ready: bool,
}

enum State {
    Stopped,
    Running(Box<Running>),
    Failed(String),
}

struct Inner {
    roots: SearchRoots,
    model_id: Mutex<String>,
    state: Mutex<State>,
    last_used: Mutex<Instant>,
    in_flight: AtomicUsize,
    shutting_down: AtomicBool,
    restarts: Mutex<RestartPolicy>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Propriétaire du processus enfant `llama-server`. Peu coûteux à cloner.
#[derive(Clone)]
pub struct LlmManager {
    inner: Arc<Inner>,
}

/// Compte une requête en cours pour que le déchargement d'inactivité ne tue jamais un serveur occupé.
struct Busy<'a>(&'a Inner);

impl<'a> Busy<'a> {
    fn new(inner: &'a Inner) -> Self {
        inner.in_flight.fetch_add(1, Ordering::SeqCst);
        *lock(&inner.last_used) = Instant::now();
        Self(inner)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        *lock(&self.0.last_used) = Instant::now();
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

impl LlmManager {
    /// Un gestionnaire qui cherche ses fichiers sous `roots`, fait tourner `model_id`,
    /// avec son thread superviseur démarré.
    #[must_use]
    pub fn new(roots: SearchRoots, model_id: &str) -> Self {
        let manager = Self {
            inner: Arc::new(Inner {
                roots,
                model_id: Mutex::new(catalog::find_or_default(model_id).id.to_owned()),
                state: Mutex::new(State::Stopped),
                last_used: Mutex::new(Instant::now()),
                in_flight: AtomicUsize::new(0),
                shutting_down: AtomicBool::new(false),
                restarts: Mutex::new(RestartPolicy::default()),
            }),
        };
        let weak = Arc::downgrade(&manager.inner);
        let spawned = std::thread::Builder::new()
            .name("llm-supervisor".into())
            .spawn(move || loop {
                std::thread::sleep(SUPERVISE_EVERY);
                let Some(inner) = weak.upgrade() else { break };
                if inner.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                LlmManager { inner }.supervise();
            });
        if let Err(error) = spawned {
            tracing::error!(%error, "superviseur du LLM non démarré");
        }
        manager
    }

    /// L'id du modèle sélectionné.
    #[must_use]
    pub fn model_id(&self) -> String {
        lock(&self.inner.model_id).clone()
    }

    /// Sélectionne un autre modèle ; un serveur en marche pour l'ancien est arrêté
    /// et la requête suivante démarre le nouveau.
    pub fn set_model(&self, model_id: &str) {
        let id = catalog::find_or_default(model_id).id.to_owned();
        let changed = {
            let mut current = lock(&self.inner.model_id);
            let changed = *current != id;
            *current = id;
            changed
        };
        if changed {
            let mut state = lock(&self.inner.state);
            if matches!(&*state, State::Running(_) | State::Failed(_)) {
                tracing::info!("modèle LLM changé : arrêt du serveur en cours");
                *state = State::Stopped;
            }
        }
    }

    /// Chemins du serveur et du modèle sélectionné, si les deux existent.
    #[must_use]
    pub fn resolve_files(&self) -> (Option<PathBuf>, Option<PathBuf>) {
        let model = catalog::find_or_default(&self.model_id());
        (
            catalog::first_existing(&self.inner.roots.server_candidates()),
            catalog::first_existing(&self.inner.roots.model_candidates(model.file)),
        )
    }

    /// Indique si le modèle sélectionné peut tourner ici (serveur et GGUF présents).
    #[must_use]
    pub fn is_available(&self) -> bool {
        matches!(self.resolve_files(), (Some(_), Some(_)))
    }

    /// État pour l'interface.
    #[must_use]
    pub fn status(&self) -> LlmStatus {
        let model_id = self.model_id();
        let (state, message) = match &*lock(&self.inner.state) {
            State::Stopped => (LlmState::Stopped, None),
            State::Running(running) if running.ready => (LlmState::Ready, None),
            State::Running(_) => (LlmState::Starting, None),
            State::Failed(message) => (LlmState::Error, Some(message.clone())),
        };
        LlmStatus {
            state,
            model_id,
            message,
        }
    }

    /// Démarre le serveur en arrière-plan s'il ne tourne pas, pour que le
    /// modèle se charge pendant que l'utilisateur parle. Ne bloque jamais sur le chargement.
    pub fn prewarm(&self) {
        *lock(&self.inner.last_used) = Instant::now();
        if let Err(error) = self.ensure_started() {
            tracing::debug!(%error, "préchargement du LLM impossible");
        }
    }

    /// Envoie `messages` et renvoie la réponse. Attend jusqu'à
    /// [`STARTUP_WAIT`] un serveur en démarrage, puis accorde à la requête
    /// elle-même `timeout`.
    ///
    /// # Errors
    /// Quand le serveur ne peut pas démarrer ou s'arrête pendant le chargement, n'est pas prêt
    /// dans le délai [`STARTUP_WAIT`], ou que la requête échoue ou dépasse `timeout`.
    pub async fn chat(
        &self,
        messages: &[ChatMessage],
        max_tokens: u32,
        timeout: Duration,
    ) -> Result<String, LlmError> {
        let _busy = Busy::new(&self.inner);
        let client = self.wait_ready(Instant::now() + STARTUP_WAIT).await?;
        tokio::time::timeout(timeout, client.chat(messages, max_tokens))
            .await
            .map_err(|_| LlmError::Timeout)?
    }

    /// Chemin du GGUF de `model` s'il est sur le disque.
    #[must_use]
    pub fn model_path(&self, model: &catalog::LlmModel) -> Option<PathBuf> {
        catalog::first_existing(&self.inner.roots.model_candidates(model.file))
    }

    /// Tue le serveur pour de bon (Voice se ferme).
    pub fn shutdown(&self) {
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        let mut state = lock(&self.inner.state);
        if matches!(&*state, State::Running(_)) {
            tracing::info!("arrêt de llama-server");
        }
        // Libérer le processus le tue.
        *state = State::Stopped;
    }

    /// Renvoie le client d'un serveur en marche, en en démarrant un si besoin.
    fn ensure_started(&self) -> Result<LocalClient, LlmError> {
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(LlmError::ShuttingDown);
        }
        let model_id = self.model_id();
        let mut state = lock(&self.inner.state);
        if let State::Running(running) = &mut *state {
            if running.process.exit_code().is_none() && running.model_id == model_id {
                return Ok(running.client.clone());
            }
        }
        match self.spawn(&model_id) {
            Ok(running) => {
                let client = running.client.clone();
                *state = State::Running(Box::new(running));
                Ok(client)
            }
            Err(error) => {
                *state = State::Failed(error.to_string());
                Err(error)
            }
        }
    }

    fn spawn(&self, model_id: &str) -> Result<Running, LlmError> {
        let model = catalog::find_or_default(model_id);
        let roots = &self.inner.roots;
        let server_candidates = roots.server_candidates();
        let binary = catalog::first_existing(&server_candidates).ok_or_else(|| {
            LlmError::ServerMissing(
                server_candidates
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| PathBuf::from(catalog::LLAMA_SERVER_EXE)),
            )
        })?;
        let model_candidates = roots.model_candidates(model.file);
        let model_path = catalog::first_existing(&model_candidates).ok_or_else(|| {
            LlmError::ModelMissing(
                model_candidates
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| PathBuf::from(model.file)),
            )
        })?;
        let config = ServerConfig {
            binary,
            model: model_path,
            port: free_port()?,
        };
        let client = LocalClient::new(&config.base_url())?;
        let process = ServerProcess::spawn(&config)?;
        tracing::info!(
            pid = process.pid(),
            port = config.port,
            model = model.id,
            "llama-server lancé"
        );
        Ok(Running {
            process,
            client,
            model_id: model.id.to_owned(),
            ready: false,
        })
    }

    /// Attend que le serveur réponde à `/health`, ou `deadline`. Échoue
    /// aussitôt si le processus s'arrête pendant le chargement (pas de boucle de redémarrage ici : le
    /// superviseur gère les plantages).
    async fn wait_ready(&self, deadline: Instant) -> Result<LocalClient, LlmError> {
        let client = self.ensure_started()?;
        loop {
            if self.is_marked_ready() {
                return Ok(client);
            }
            if !self.is_running() {
                return Err(LlmError::Exited);
            }
            if client.is_healthy().await {
                self.mark_ready();
                return Ok(client);
            }
            if Instant::now() + HEALTH_POLL >= deadline {
                return Err(LlmError::Timeout);
            }
            tokio::time::sleep(HEALTH_POLL).await;
        }
    }

    /// Indique si un processus serveur est vivant (en démarrage ou prêt).
    fn is_running(&self) -> bool {
        match &mut *lock(&self.inner.state) {
            State::Running(running) => running.process.exit_code().is_none(),
            _ => false,
        }
    }

    fn is_marked_ready(&self) -> bool {
        matches!(&*lock(&self.inner.state), State::Running(running) if running.ready)
    }

    fn mark_ready(&self) {
        if let State::Running(running) = &mut *lock(&self.inner.state) {
            if !running.ready {
                running.ready = true;
                tracing::info!(pid = running.process.pid(), "llama-server prêt");
            }
        }
    }

    /// Un passage du superviseur : constater la fin du chargement du modèle, redémarrer après
    /// un plantage, décharger en cas d'inactivité.
    fn supervise(&self) {
        let mut probe = None;
        let crashed = {
            let mut state = lock(&self.inner.state);
            let State::Running(running) = &mut *state else {
                return;
            };
            if !running.ready {
                probe = Some(running.client.clone());
            }
            if let Some(code) = running.process.exit_code() {
                tracing::warn!(
                    code,
                    pid = running.process.pid(),
                    "llama-server s'est arrêté"
                );
                *state = State::Stopped;
                true
            } else {
                let idle_for = lock(&self.inner.last_used).elapsed();
                if should_unload(idle_for, self.inner.in_flight.load(Ordering::SeqCst)) {
                    tracing::info!("LLM inutilisé depuis 10 min : déchargement");
                    *state = State::Stopped;
                }
                false
            }
        };
        if let (false, Some(client)) = (crashed, probe) {
            // Un simple thread, hors du runtime async : bloquer ne pose pas de problème.
            if tauri::async_runtime::block_on(client.is_healthy()) {
                self.mark_ready();
            }
        }
        if crashed {
            if lock(&self.inner.restarts).allow(Instant::now()) {
                tracing::info!("relance de llama-server après arrêt inattendu");
                if let Err(error) = self.ensure_started() {
                    tracing::warn!(%error, "relance de llama-server impossible");
                }
            } else {
                tracing::error!("llama-server s'arrête en boucle : relance abandonnée");
                *lock(&self.inner.state) = State::Failed(
                    "Le modèle de mise en forme s'arrête sans cesse. Choisis-en un autre ou redémarre Voice."
                        .to_owned(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_roots() -> SearchRoots {
        SearchRoots::default()
    }

    #[test]
    fn restarts_are_capped_within_the_window() {
        let mut policy = RestartPolicy::default();
        let t0 = Instant::now();
        for i in 0..u32::try_from(MAX_RESTARTS).unwrap() {
            assert!(policy.allow(t0 + Duration::from_secs(u64::from(i))));
        }
        assert!(!policy.allow(t0 + Duration::from_secs(5)));
        // Une fois la fenêtre de temps passée, les redémarrages sont de nouveau permis.
        assert!(policy.allow(t0 + RESTART_WINDOW + Duration::from_secs(10)));
    }

    #[test]
    fn only_an_idle_server_is_unloaded() {
        assert!(!should_unload(Duration::from_secs(60), 0));
        assert!(should_unload(IDLE_UNLOAD, 0));
        assert!(!should_unload(IDLE_UNLOAD * 2, 1));
    }

    #[test]
    fn missing_files_fail_fast_and_are_reported() {
        let manager = LlmManager::new(empty_roots(), "inconnu");
        assert_eq!(manager.model_id(), catalog::DEFAULT_LLM_MODEL_ID);
        assert!(!manager.is_available());
        let started = Instant::now();
        let result = tauri::async_runtime::block_on(manager.chat(
            &super::super::prompt::command_messages("bonjour", None, &[]),
            16,
            Duration::from_secs(3),
        ));
        assert!(matches!(result, Err(LlmError::ServerMissing(_))));
        assert!(started.elapsed() < Duration::from_secs(1));
        let status = manager.status();
        assert_eq!(status.state, LlmState::Error);
        assert!(status.message.is_some());
        manager.shutdown();
    }

    #[test]
    fn a_model_change_is_normalised_and_resets_a_failure() {
        let manager = LlmManager::new(empty_roots(), catalog::DEFAULT_LLM_MODEL_ID);
        manager.prewarm();
        assert_eq!(manager.status().state, LlmState::Error);
        manager.set_model("lfm3-1.7b");
        assert_eq!(manager.model_id(), "lfm3-1.7b");
        assert_eq!(manager.status().state, LlmState::Stopped);
        manager.set_model("n'existe pas");
        assert_eq!(manager.model_id(), catalog::DEFAULT_LLM_MODEL_ID);
    }

    #[test]
    fn nothing_starts_after_shutdown() {
        let manager = LlmManager::new(empty_roots(), catalog::DEFAULT_LLM_MODEL_ID);
        manager.shutdown();
        let result = tauri::async_runtime::block_on(manager.chat(&[], 16, Duration::from_secs(1)));
        assert!(matches!(result, Err(LlmError::ShuttingDown)));
    }
}
