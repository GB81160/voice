//! Implémentation des raccourcis clavier fondée sur le hook voice-keys
//!
//! Ce module offre une alternative au plugin global-shortcut de Tauri, en utilisant
//! la bibliothèque voice-keys pour mieux contrôler les événements clavier.
//!
//! ## Architecture
//!
//! L'implémentation utilise un thread gestionnaire dédié qui possède le `HotkeyManager` :
//!
//! ```text
//! ┌─────────────────┐    commandes      ┌──────────────────────┐
//! │ Thread principal│ ───────────────▶ │  Thread gestionnaire │
//! │                 │    (par canal)    │                      │
//! │ - register()    │                   │ - garde HotkeyManager│
//! │ - unregister()  │                   │ - lit les événements │
//! └─────────────────┘                   │ - lance les actions  │
//!                                       └──────────────────────┘
//! ```
//!
//! Cette conception garantit la sûreté entre threads, puisque `HotkeyManager` n'est
//! accédé que depuis un seul thread. Les commandes (register/unregister) sont
//! envoyées par un canal mpsc et leurs réponses attendues de façon synchrone.
//!
//! ## Mode enregistrement
//!
//! Pour capturer les touches dans l'interface, un `KeyboardListener` distinct est
//! créé à la demande et interrogé depuis un thread d'enregistrement dédié. Les
//! événements sont émis vers le front via le système d'événements de Tauri.

use log::{debug, error, info, warn};
use serde::Serialize;
use specta::Type;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use tauri::{AppHandle, Emitter, Manager};
use voice_keys::{Hotkey, HotkeyId, HotkeyManager, HotkeyState, KeyboardListener};

use crate::settings::{self, get_settings, ShortcutBinding};
use crate::voice::shortcuts::messages;

use super::handler::handle_shortcut_event;

/// Commandes qui peuvent être envoyées au thread gestionnaire des raccourcis
enum ManagerCommand {
    Register {
        binding_id: String,
        hotkey_string: String,
        response: Sender<Result<(), String>>,
    },
    Unregister {
        binding_id: String,
        response: Sender<Result<(), String>>,
    },
    Shutdown,
}

/// État du gestionnaire de raccourcis voice-keys
pub struct KeyboardHookState {
    /// Canal d'envoi des commandes au thread gestionnaire (dans un Mutex pour Sync)
    command_sender: Mutex<Sender<ManagerCommand>>,
    /// Handle du thread gestionnaire (dans un Mutex pour Sync, permet un join correct à la destruction)
    thread_handle: Mutex<Option<JoinHandle<()>>>,
    /// Écouteur d'enregistrement pour la capture des touches dans l'interface (actif seulement pendant l'enregistrement)
    recording_listener: Mutex<Option<KeyboardListener>>,
    /// Drapeau indiquant si on est en mode enregistrement
    is_recording: AtomicBool,
    /// L'identifiant du raccourci en cours d'enregistrement (s'il y en a un)
    recording_binding_id: Mutex<Option<String>>,
    /// Drapeau d'arrêt de la boucle d'enregistrement
    recording_running: Arc<AtomicBool>,
}

/// Événement de touche envoyé au front en mode enregistrement
#[derive(Debug, Clone, Serialize, Type)]
pub struct FrontendKeyEvent {
    /// Touches de modification actuellement enfoncées
    pub modifiers: Vec<String>,
    /// La touche enfoncée (s'il y en a une)
    pub key: Option<String>,
    /// S'il s'agit d'un événement d'appui
    pub is_key_down: bool,
    /// La chaîne complète du raccourci (par exemple "option+space")
    pub hotkey_string: String,
}

impl KeyboardHookState {
    /// Crée un nouveau KeyboardHookState
    pub fn new(app: AppHandle) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<ManagerCommand>();

        // Démarre le thread gestionnaire
        let app_clone = app.clone();
        // Crée le gestionnaire ici plutôt que dans le thread, pour qu'un échec au démarrage
        // (par exemple une permission d'accessibilité manquante) remonte à l'appelant, qui
        // peut alors se rabattre sur l'implémentation Tauri.
        let manager = HotkeyManager::new_with_blocking().map_err(|e| {
            error!("Failed to create HotkeyManager: {e}");
            messages::HOOK_FAILED.to_owned()
        })?;
        let thread_handle = thread::spawn(move || {
            Self::manager_thread(cmd_rx, app_clone, manager);
        });

        Ok(Self {
            command_sender: Mutex::new(cmd_tx),
            thread_handle: Mutex::new(Some(thread_handle)),
            recording_listener: Mutex::new(None),
            is_recording: AtomicBool::new(false),
            recording_binding_id: Mutex::new(None),
            recording_running: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Le thread gestionnaire principal : possède le HotkeyManager et traite les commandes
    fn manager_thread(cmd_rx: Receiver<ManagerCommand>, app: AppHandle, manager: HotkeyManager) {
        info!("voice-keys manager thread started");
        // Voice : ce thread horodate chaque appui et relâchement (la décision entre
        // maintien et appui bref) ; sur une machine chargée, il prenait du retard et un
        // appui bref était lu comme un maintien. Il ne fait que transmettre des événements,
        // il peut donc tourner avec une priorité supérieure au reste.
        // SAFETY : le pseudo-handle du thread courant n'a pas besoin d'être fermé.
        unsafe {
            let _ = windows::Win32::System::Threading::SetThreadPriority(
                windows::Win32::System::Threading::GetCurrentThread(),
                windows::Win32::System::Threading::THREAD_PRIORITY_HIGHEST,
            );
        }

        // Associe les identifiants de raccourci aux HotkeyId et aux chaînes de raccourci
        let mut binding_to_hotkey: HashMap<String, HotkeyId> = HashMap::new();
        let mut hotkey_to_binding: HashMap<HotkeyId, (String, String)> = HashMap::new(); // (binding_id, hotkey_string)

        loop {
            // Vérifie les événements de raccourci (sans blocage)
            while let Some(event) = manager.try_recv() {
                if let Some((binding_id, hotkey_string)) = hotkey_to_binding.get(&event.id) {
                    debug!(
                        "voice-keys event: binding={}, hotkey={}, state={:?}",
                        binding_id, hotkey_string, event.state
                    );
                    let is_pressed = event.state == HotkeyState::Pressed;
                    handle_shortcut_event(&app, binding_id, hotkey_string, is_pressed);
                }
            }

            // Vérifie les commandes (sans blocage, avec délai)
            match cmd_rx.recv_timeout(std::time::Duration::from_millis(10)) {
                Ok(cmd) => match cmd {
                    ManagerCommand::Register {
                        binding_id,
                        hotkey_string,
                        response,
                    } => {
                        let result = Self::do_register(
                            &manager,
                            &mut binding_to_hotkey,
                            &mut hotkey_to_binding,
                            &binding_id,
                            &hotkey_string,
                        );
                        let _ = response.send(result);
                    }
                    ManagerCommand::Unregister {
                        binding_id,
                        response,
                    } => {
                        let result = Self::do_unregister(
                            &manager,
                            &mut binding_to_hotkey,
                            &mut hotkey_to_binding,
                            &binding_id,
                        );
                        let _ = response.send(result);
                    }
                    ManagerCommand::Shutdown => {
                        info!("voice-keys manager thread shutting down");
                        break;
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Aucune commande, on continue
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    info!("Command channel disconnected, shutting down");
                    break;
                }
            }
        }

        info!("voice-keys manager thread stopped");
    }

    /// Enregistre un raccourci
    fn do_register(
        manager: &HotkeyManager,
        binding_to_hotkey: &mut HashMap<String, HotkeyId>,
        hotkey_to_binding: &mut HashMap<HotkeyId, (String, String)>,
        binding_id: &str,
        hotkey_string: &str,
    ) -> Result<(), String> {
        let hotkey: Hotkey = hotkey_string.parse().map_err(|e| {
            warn!("Failed to parse hotkey '{}': {}", hotkey_string, e);
            messages::from_hook_error(&e)
        })?;

        let id = manager.register(hotkey).map_err(|e| {
            warn!("Failed to register hotkey: {}", e);
            messages::from_hook_error(&e)
        })?;

        binding_to_hotkey.insert(binding_id.to_string(), id);
        hotkey_to_binding.insert(id, (binding_id.to_string(), hotkey_string.to_string()));

        debug!(
            "Registered voice-keys shortcut: {} -> {:?}",
            binding_id, hotkey
        );
        Ok(())
    }

    /// Désenregistre un raccourci
    fn do_unregister(
        manager: &HotkeyManager,
        binding_to_hotkey: &mut HashMap<String, HotkeyId>,
        hotkey_to_binding: &mut HashMap<HotkeyId, (String, String)>,
        binding_id: &str,
    ) -> Result<(), String> {
        if let Some(id) = binding_to_hotkey.remove(binding_id) {
            manager
                .unregister(id)
                .map_err(|e| format!("Failed to unregister hotkey: {}", e))?;
            hotkey_to_binding.remove(&id);
            debug!("Unregistered voice-keys shortcut: {}", binding_id);
        }
        Ok(())
    }

    /// Enregistre une association de raccourci
    pub fn register(&self, binding: &ShortcutBinding) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.command_sender
            .lock()
            .map_err(|_| messages::NOT_RESPONDING)?
            .send(ManagerCommand::Register {
                binding_id: binding.id.clone(),
                hotkey_string: binding.current_binding.clone(),
                response: tx,
            })
            .map_err(|_| messages::NOT_RESPONDING)?;

        rx.recv().map_err(|_| messages::NOT_RESPONDING)?
    }

    /// Désenregistre une association de raccourci
    pub fn unregister(&self, binding: &ShortcutBinding) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.command_sender
            .lock()
            .map_err(|_| "Failed to lock command_sender")?
            .send(ManagerCommand::Unregister {
                binding_id: binding.id.clone(),
                response: tx,
            })
            .map_err(|_| "Failed to send unregister command")?;

        rx.recv()
            .map_err(|_| "Failed to receive unregister response")?
    }

    /// Démarre le mode enregistrement pour un raccourci donné
    pub fn start_recording(&self, app: &AppHandle, binding_id: String) -> Result<(), String> {
        if self.is_recording.load(Ordering::SeqCst) {
            return Err(messages::ALREADY_CAPTURING.into());
        }

        // Crée un nouvel écouteur clavier pour l'enregistrement
        let listener = KeyboardListener::new().map_err(|e| {
            warn!("Failed to create keyboard listener: {}", e);
            messages::CAPTURE_FAILED.to_owned()
        })?;

        {
            let mut recording = self
                .recording_listener
                .lock()
                .map_err(|_| messages::NOT_RESPONDING)?;
            *recording = Some(listener);
        }
        {
            let mut binding = self
                .recording_binding_id
                .lock()
                .map_err(|_| messages::NOT_RESPONDING)?;
            *binding = Some(binding_id);
        }

        self.is_recording.store(true, Ordering::SeqCst);
        self.recording_running.store(true, Ordering::SeqCst);

        // Démarre un thread qui émet les événements de touche vers le front
        let app_clone = app.clone();
        let recording_running = Arc::clone(&self.recording_running);
        thread::spawn(move || {
            Self::recording_loop(app_clone, recording_running);
        });

        debug!("Started voice-keys recording mode");
        Ok(())
    }

    /// Boucle d'enregistrement : émet les événements de touche vers le front pendant l'enregistrement
    fn recording_loop(app: AppHandle, running: Arc<AtomicBool>) {
        while running.load(Ordering::SeqCst) {
            let event = {
                let state = match app.try_state::<KeyboardHookState>() {
                    Some(s) => s,
                    None => break,
                };
                let listener = state.recording_listener.lock().ok();
                listener.as_ref().and_then(|l| l.as_ref()?.try_recv())
            };

            if let Some(key_event) = event {
                // Convertit dans un format adapté au front
                let frontend_event = FrontendKeyEvent {
                    modifiers: modifiers_to_strings(key_event.modifiers),
                    key: key_event.key.map(|k| k.to_string().to_lowercase()),
                    is_key_down: key_event.is_key_down,
                    hotkey_string: key_event
                        .as_hotkey()
                        .map(|h| h.to_voice_string())
                        .unwrap_or_default(),
                };

                // Émet vers le front
                if let Err(e) = app.emit("shortcut-key-event", &frontend_event) {
                    error!("Failed to emit key event: {}", e);
                }
            } else {
                thread::sleep(std::time::Duration::from_millis(10));
            }
        }

        debug!("Recording loop ended");
    }

    /// Arrête le mode enregistrement
    pub fn stop_recording(&self) -> Result<(), String> {
        self.is_recording.store(false, Ordering::SeqCst);
        self.recording_running.store(false, Ordering::SeqCst);

        {
            let mut recording = self
                .recording_listener
                .lock()
                .map_err(|_| messages::NOT_RESPONDING)?;
            *recording = None;
        }
        {
            let mut binding = self
                .recording_binding_id
                .lock()
                .map_err(|_| messages::NOT_RESPONDING)?;
            *binding = None;
        }

        debug!("Stopped voice-keys recording mode");
        Ok(())
    }
}

impl Drop for KeyboardHookState {
    fn drop(&mut self) {
        // Signale l'arrêt de l'enregistrement
        self.recording_running.store(false, Ordering::SeqCst);
        self.is_recording.store(false, Ordering::SeqCst);

        // Envoie la commande d'arrêt
        if let Ok(sender) = self.command_sender.lock() {
            let _ = sender.send(ManagerCommand::Shutdown);
        }

        // Attend la fin du thread gestionnaire
        if let Ok(mut handle) = self.thread_handle.lock() {
            if let Some(h) = handle.take() {
                let _ = h.join();
            }
        }
    }
}

/// Convertit les Modifiers de voice-keys en liste de chaînes
fn modifiers_to_strings(modifiers: voice_keys::Modifiers) -> Vec<String> {
    let mut result = Vec::new();

    if modifiers.contains(voice_keys::Modifiers::CTRL) {
        result.push("ctrl".to_string());
    }
    if modifiers.contains(voice_keys::Modifiers::OPT) {
        result.push("alt".to_string());
    }
    if modifiers.contains(voice_keys::Modifiers::SHIFT) {
        result.push("shift".to_string());
    }
    if modifiers.contains(voice_keys::Modifiers::CMD) {
        result.push("super".to_string());
    }
    if modifiers.contains(voice_keys::Modifiers::FN) {
        result.push("fn".to_string());
    }

    result
}

/// Valide une chaîne de raccourci pour l'implémentation par hook clavier.
/// Le hook clavier est plus permissif : il accepte les combinaisons de modificateurs seuls et la touche fn.
pub fn validate_shortcut(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err(messages::EMPTY.into());
    }
    // Le hook clavier accepte les combinaisons de modificateurs seuls, de touche seule et de modificateur + touche
    // On vérifie seulement que la chaîne est analysable
    raw.parse::<Hotkey>()
        .map(|_| ())
        .map_err(|e| messages::from_hook_error(&e))
}

/// Initialise les raccourcis voice-keys
pub fn init_shortcuts(app: &AppHandle) -> Result<(), String> {
    let state = KeyboardHookState::new(app.clone())?;

    let default_bindings = settings::get_default_settings().bindings;
    let user_settings = settings::load_or_create_app_settings(app);

    // Enregistre tous les raccourcis sauf l'annulation (qui est dynamique)
    for (id, default_binding) in default_bindings {
        if !super::binding_is_active(&id, &user_settings) {
            continue;
        }

        let binding = user_settings
            .bindings
            .get(&id)
            .cloned()
            .unwrap_or(default_binding);

        if let Err(e) = state.register(&binding) {
            error!(
                "Failed to register voice-keys shortcut {} during init: {}",
                id, e
            );
        }
    }

    app.manage(state);
    info!("voice-keys shortcuts initialized");
    Ok(())
}

/// Enregistre un raccourci
pub fn register_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let state = app
        .try_state::<KeyboardHookState>()
        .ok_or("Les raccourcis clavier ne sont pas encore prêts")?;
    state.register(&binding)
}

/// Désenregistre un raccourci
pub fn unregister_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let state = app
        .try_state::<KeyboardHookState>()
        .ok_or("Les raccourcis clavier ne sont pas encore prêts")?;
    state.unregister(&binding)
}

/// Démarre le mode d'enregistrement des touches
#[tauri::command]
#[specta::specta]
pub fn start_shortcut_recording(app: AppHandle, binding_id: String) -> Result<(), String> {
    let settings = get_settings(&app);
    if settings.keyboard_implementation != settings::KeyboardImplementation::KeyboardHook {
        return Err(messages::CAPTURE_UNAVAILABLE.into());
    }

    let state = app
        .try_state::<KeyboardHookState>()
        .ok_or("Les raccourcis clavier ne sont pas encore prêts")?;

    // Suspend tous les raccourcis enregistrés, pour qu'une combinaison qui recoupe un
    // raccourci existant ne puisse pas le déclencher (ni voir ses touches avalées) en pleine capture.
    super::suspend_all_shortcuts(&app);

    let result = state.start_recording(&app, binding_id);
    if result.is_err() {
        super::resume_all_shortcuts(&app);
    }
    result
}

/// Arrête le mode d'enregistrement des touches
#[tauri::command]
#[specta::specta]
pub fn stop_shortcut_recording(app: AppHandle) -> Result<(), String> {
    let settings = get_settings(&app);
    if settings.keyboard_implementation != settings::KeyboardImplementation::KeyboardHook {
        return Err(messages::CAPTURE_UNAVAILABLE.into());
    }

    let state = app
        .try_state::<KeyboardHookState>()
        .ok_or("Les raccourcis clavier ne sont pas encore prêts")?;

    // Restaure les raccourcis depuis les réglages, quelle que soit la façon dont
    // l'enregistrement s'est terminé. Une validation a déjà enregistré le nouveau
    // raccourci via change_binding ; le réenregistrer ici échoue proprement et est ignoré.
    let result = state.stop_recording();
    super::resume_all_shortcuts(&app);
    result
}
