//! Autorisation du micro : les réglages de confidentialité de Windows, dans le registre.

use crate::Permission;

/// Les trois interrupteurs de confidentialité du micro de Windows ; un seul "Deny" et WASAPI refuse
/// le flux. Windows ne demande jamais rien à une application de bureau.
pub(crate) fn permission_status() -> Permission {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
    let switches = [
        // « Accès au microphone », pour tous les utilisateurs de l'appareil.
        windows_consent(HKEY_LOCAL_MACHINE, STORE),
        // « Autoriser les applications à accéder à votre microphone », pour cet utilisateur (applications de bureau comprises).
        windows_consent(HKEY_CURRENT_USER, STORE),
        // « Autoriser les applications de bureau à accéder à votre microphone », pour cet utilisateur.
        windows_consent(HKEY_CURRENT_USER, &format!(r"{STORE}\NonPackaged")),
    ];
    if switches.iter().any(|s| s.as_deref() == Some("Deny")) {
        Permission::Denied
    } else if switches.iter().all(|s| s.as_deref() == Some("Allow")) {
        Permission::Granted
    } else {
        Permission::Unknown
    }
}

/// La valeur "Value" du magasin de consentement sous `subkey`, si elle est lisible.
fn windows_consent(root: windows::Win32::System::Registry::HKEY, subkey: &str) -> Option<String> {
    use windows::{
        Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW},
        core::{HSTRING, w},
    };

    let subkey = HSTRING::from(subkey);
    // "Allow", "Deny" ou "Prompt".
    let mut buffer = [0u16; 16];
    let mut bytes = size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            &subkey,
            w!("Value"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    status.ok().ok()?;
    // `bytes` inclut le NUL final.
    let len = (bytes as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buffer[..len]))
}
