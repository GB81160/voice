use crate::managers::audio::AudioRecordingManager;
use crate::managers::transcription::TranscriptionManager;
use crate::shortcut;
use crate::TranscriptionCoordinator;
use log::info;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

// Réexporte tous les modules utilitaires pour un accès facile
// pub use crate::audio_feedback::*;
pub use crate::clipboard::*;
pub use crate::overlay::*;
pub use crate::tray::*;

/// Voice : le texte dicté n'atteint jamais les journaux, quel que soit le build (l'app
/// amont le gardait dans les builds de développement). Ne pas l'utiliser non plus pour
/// des secrets comme des clés d'API.
pub fn redact_text(text: &str) -> &str {
    let _ = text;
    "[REDACTED]"
}

/// Taille d'ouverture et taille minimale de la page de la fenêtre principale, en pixels logiques.
/// Voice : taille d'ouverture de la fenêtre principale (barre latérale + contenu).
pub const MAIN_WINDOW_SIZE: (f64, f64) = (1180.0, 780.0);
/// Taille minimale : en dessous, la barre latérale et les cartes se chevauchent.
pub const MAIN_WINDOW_MIN_SIZE: (f64, f64) = (960.0, 640.0);

/// Arguments `WebView2` de toutes les fenêtres de Voice (la fenêtre principale et la
/// barre partagent un même dossier de données, elles doivent donc partager aussi ces
/// arguments). Ils remplacent les valeurs par défaut de Wry, qui viennent donc en
/// premier. Ensuite : pas de mise à jour des composants
/// (`edge.microsoft.com/componentupdater` à chaque démarrage), pas d'activité réseau
/// en arrière-plan et pas de découverte automatique du proxy (requêtes `wpad`) : les
/// pages de Voice sont toutes locales.
pub const WEBVIEW_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --disable-component-update --disable-background-networking --no-proxy-server";

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
fn native_machine_is_arm64(native_machine: Option<u16>) -> bool {
    native_machine == Some(IMAGE_FILE_MACHINE_ARM64)
}

/// Indique s'il s'agit du build Windows x64 exécuté en émulation sur Windows ARM64.
///
/// Seule cette combinaison exacte de processus et d'hôte désactive le chemin GPU de
/// transcribe.cpp. La détection échoue volontairement en mode ouvert : un hôte x64
/// natif, une version de Windows plus ancienne sans `IsWow64Process2`, ou toute erreur
/// d'API laisse le comportement existant inchangé.
pub fn is_windows_x64_emulated_on_arm64() -> bool {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        use std::sync::OnceLock;

        static DETECTED: OnceLock<bool> = OnceLock::new();
        *DETECTED.get_or_init(|| native_machine_is_arm64(native_windows_machine()))
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    {
        false
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn native_windows_machine() -> Option<u16> {
    use windows::core::{s, w, BOOL};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Threading::GetCurrentProcess;

    type IsWow64Process2 = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> BOOL;

    // Résout IsWow64Process2 dynamiquement, pour que le simple lancement de Voice
    // n'élève jamais la version minimale de Windows. Les versions de Windows sur ARM
    // fournissent cette API, et un symbole absent ou une requête échouée conserve sans
    // risque le comportement x64.
    unsafe {
        let kernel32 = GetModuleHandleW(w!("kernel32.dll")).ok()?;
        let address = GetProcAddress(kernel32, s!("IsWow64Process2"))?;
        // SAFETY : GetProcAddress a renvoyé le symbole documenté IsWow64Process2 ; les
        // pointeurs de fonction ont la même représentation sur les Windows pris en charge.
        let is_wow64_process2: IsWow64Process2 = std::mem::transmute(address);
        let mut process_machine = 0u16;
        let mut native_machine = 0u16;
        is_wow64_process2(
            GetCurrentProcess(),
            &mut process_machine,
            &mut native_machine,
        )
        .as_bool()
        .then_some(native_machine)
    }
}

/// Ce que Windows a indiqué sur le niveau d'intégrité du processus de la fenêtre au premier plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ForegroundIntegrity {
    Level(u32),
    /// Windows a refusé la requête. C'est le cas pour un processus élevé sous un autre
    /// compte, auquel Voice ne peut pas non plus envoyer de saisie.
    Denied,
    /// Aucune fenêtre au premier plan, ou la requête a échoué pour une autre raison.
    Unknown,
}

/// Échec en mode ouvert : quand l'un des niveaux est inconnu, Voice colle normalement.
fn integrity_blocks_input(foreground: ForegroundIntegrity, ours: Option<u32>) -> bool {
    match foreground {
        ForegroundIntegrity::Level(theirs) => ours.is_some_and(|ours| theirs > ours),
        ForegroundIntegrity::Denied => true,
        ForegroundIntegrity::Unknown => false,
    }
}

/// Indique si la fenêtre au premier plan écarte les frappes que Voice lui envoie.
///
/// Windows bloque la saisie envoyée à un processus de niveau d'intégrité supérieur,
/// comme une app lancée avec « Exécuter en tant qu'administrateur », et `SendInput`
/// n'est pas documenté comme le signalant.
pub fn foreground_window_is_elevated() -> bool {
    use windows::Win32::System::Threading::GetCurrentProcess;

    // SAFETY : le pseudo-handle de GetCurrentProcess est toujours valide et n'a
    // pas besoin d'être fermé.
    let ours = unsafe { process_integrity_level(GetCurrentProcess()) }.ok();
    let foreground = foreground_integrity();
    log::debug!("Integrity levels: foreground {foreground:?}, Voice {ours:?}");
    integrity_blocks_input(foreground, ours)
}

fn foreground_integrity() -> ForegroundIntegrity {
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    // SAFETY : chaque handle est vérifié avant usage, et le handle du processus est
    // fermé avant de rendre la main.
    let level = unsafe {
        let window = GetForegroundWindow();
        if window.is_invalid() {
            return ForegroundIntegrity::Unknown;
        }
        let mut process_id = 0u32;
        if GetWindowThreadProcessId(window, Some(&mut process_id)) == 0 {
            return ForegroundIntegrity::Unknown;
        }
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).and_then(|process| {
            let level = process_integrity_level(process);
            let _ = CloseHandle(process);
            level
        })
    };

    match level {
        Ok(level) => ForegroundIntegrity::Level(level),
        Err(e) if e.code() == E_ACCESSDENIED => ForegroundIntegrity::Denied,
        Err(e) => {
            log::debug!("Couldn't read the focused window's integrity level: {e}");
            ForegroundIntegrity::Unknown
        }
    }
}

/// Le niveau d'intégrité de `process`, par exemple `0x2000` pour une app normale et
/// `0x3000` pour une app lancée en tant qu'administrateur.
///
/// # Safety
/// `process` doit être un handle valide avec `PROCESS_QUERY_LIMITED_INFORMATION`.
unsafe fn process_integrity_level(
    process: windows::Win32::Foundation::HANDLE,
) -> windows::core::Result<u32> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
        TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::OpenProcessToken;

    let mut token = HANDLE::default();
    OpenProcessToken(process, TOKEN_QUERY, &mut token)?;

    // Un TOKEN_MANDATORY_LABEL suivi du SID vers lequel il pointe ; un SID fait au plus
    // 68 octets. Des éléments u64 gardent le tampon aligné pour la structure.
    let mut buffer = [0u64; 16];
    let mut written = 0u32;
    let queried = GetTokenInformation(
        token,
        TokenIntegrityLevel,
        Some(buffer.as_mut_ptr().cast()),
        std::mem::size_of_val(&buffer) as u32,
        &mut written,
    );
    let _ = CloseHandle(token);
    queried?;

    // Le niveau est la dernière sous-autorité du SID.
    let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
    let count = u32::from(*GetSidSubAuthorityCount(sid));
    Ok(*GetSidSubAuthority(sid, count.saturating_sub(1)))
}

/// Fonction d'annulation centralisée, appelable depuis n'importe où dans l'app.
/// Annule à la fois l'enregistrement et la transcription, et met à jour l'état de l'interface.
pub fn cancel_current_operation(app: &AppHandle) {
    crate::timing::cancelled();
    info!("Initiating operation cancellation...");

    // Désenregistre le raccourci d'annulation de façon asynchrone
    shortcut::unregister_cancel_shortcut(app);

    // Annule tout enregistrement en cours
    let audio_manager = app.state::<Arc<AudioRecordingManager>>();
    let recording_was_active = audio_manager.is_recording();
    audio_manager.cancel_recording();

    // Abandonne toute transcription en streaming en direct, et arrête une transcription
    // déjà en cours
    let tm = app.state::<Arc<TranscriptionManager>>();
    tm.cancel_stream();
    tm.cancel_transcription();

    // Met à jour l'icône de la zone de notification et masque la barre
    set_tray_state(app, crate::tray::TrayIconState::Idle);
    hide_recording_overlay(app);

    // Décharge le modèle si le déchargement immédiat est actif. Fait avant de prévenir
    // le coordinateur, pour qu'un enregistrement lancé ensuite recharge toujours à neuf ;
    // cela n'attend pas le travail annulé, donc ne bloque jamais ce thread.
    tm.maybe_unload_immediately("cancellation");

    // Prévient le coordinateur pour qu'il garde un état de cycle de vie cohérent.
    if let Some(coordinator) = app.try_state::<TranscriptionCoordinator>() {
        coordinator.notify_cancel(recording_was_active);
    }

    info!("Operation cancellation completed - returned to idle state");
}

/// Renvoie true quand la variable d'environnement a une valeur vraie
/// (par exemple "1", "true", "yes", "on").
/// "0", "false", "no", "off" et la chaîne vide sont traités comme faux (sans tenir compte de la casse).
/// Renvoie false quand la variable n'est pas définie.
pub fn env_flag_enabled(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        ),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_integrity_level_blocks_input() {
        const MEDIUM: u32 = 0x2000;
        const HIGH: u32 = 0x3000;
        use ForegroundIntegrity::*;

        assert!(integrity_blocks_input(Level(HIGH), Some(MEDIUM)));
        assert!(!integrity_blocks_input(Level(MEDIUM), Some(MEDIUM)));
        // Voice lancé lui-même en administrateur peut coller partout.
        assert!(!integrity_blocks_input(Level(HIGH), Some(HIGH)));
        assert!(!integrity_blocks_input(Level(MEDIUM), Some(HIGH)));
        assert!(integrity_blocks_input(Denied, Some(MEDIUM)));
        assert!(!integrity_blocks_input(Unknown, Some(MEDIUM)));
        assert!(!integrity_blocks_input(Level(HIGH), None));
    }

    #[test]
    fn arm64_native_machine_is_the_only_match() {
        assert!(native_machine_is_arm64(Some(IMAGE_FILE_MACHINE_ARM64)));
        assert!(!native_machine_is_arm64(Some(0x8664))); // AMD64
        assert!(!native_machine_is_arm64(Some(0x014c))); // I386
        assert!(!native_machine_is_arm64(None)); // API indisponible ou en échec
    }

    #[test]
    fn env_flag_enabled_true_for_truthy_values() {
        for value in ["1", "true", "TRUE", "yes", "on", " 1 "] {
            std::env::set_var("VOICE_TEST_FLAG_TRUTHY", value);
            assert!(env_flag_enabled("VOICE_TEST_FLAG_TRUTHY"), "{value:?}");
        }
        std::env::remove_var("VOICE_TEST_FLAG_TRUTHY");
    }

    #[test]
    fn env_flag_enabled_false_for_falsy_or_unset() {
        assert!(!env_flag_enabled("VOICE_TEST_FLAG_UNSET"));

        for value in ["0", "false", "FALSE", "no", "off", ""] {
            std::env::set_var("VOICE_TEST_FLAG_FALSY", value);
            assert!(!env_flag_enabled("VOICE_TEST_FLAG_FALSY"), "{value:?}");
        }
        std::env::remove_var("VOICE_TEST_FLAG_FALSY");
    }
}
