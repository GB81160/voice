//! Repérage du runtime `WebView2` quand son enregistrement est incohérent.
//!
//! Le chargeur `WebView2` trouve le runtime par le registre. Si l'enregistrement désigne un
//! dossier qui n'existe plus (mise à jour interrompue, Windows Sandbox dont le registre est
//! figé alors que les fichiers suivent ceux de l'hôte), Tauri affiche « Could not find the
//! `WebView2` Runtime » et l'interface ne s'ouvre pas, alors que le runtime est bien présent.
//! Dans ce cas seulement, Voice désigne au chargeur le dossier du runtime installé par la
//! variable `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER`, documentée par Microsoft. Sur un PC sain,
//! rien ne change.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Variable lue par le chargeur `WebView2` pour forcer le dossier du runtime.
const FOLDER_ENV: &str = "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER";

/// Dossier désigné au démarrage, pour le journal (le journal n'existe pas encore à ce moment).
static FALLBACK_FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Dossier du runtime désigné par Voice au démarrage, s'il a fallu le faire.
pub fn fallback_folder() -> Option<&'static Path> {
    FALLBACK_FOLDER.get().map(PathBuf::as_path)
}

/// À appeler au début de `main`, avant Tauri : désigne le runtime `WebView2` si le chargeur
/// ne le trouve pas tout seul. Ne fait rien si la variable est déjà fixée par l'utilisateur.
pub fn ensure_discoverable() {
    if std::env::var_os(FOLDER_ENV).is_some() || runtime_version(None).is_some() {
        return;
    }
    let Some(folder) = installed_runtime_folders()
        .into_iter()
        .find(|folder| runtime_version(Some(folder)).is_some())
    else {
        return;
    };
    // Appelé au tout début de `main`, avant la création de tout autre thread.
    std::env::set_var(FOLDER_ENV, &folder);
    let _ = FALLBACK_FOLDER.set(folder);
}

/// Version du runtime vue par le chargeur `WebView2`, dans `folder` ou par le registre.
fn runtime_version(folder: Option<&Path>) -> Option<String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::GetAvailableCoreWebView2BrowserVersionString;
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    let mut version = PWSTR::null();
    let folder = folder.map(|f| HSTRING::from(f.as_os_str()));
    let folder_ptr = folder
        .as_ref()
        .map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr()));
    // SAFETY: `folder_ptr` est nul ou pointe vers `folder`, vivant jusqu'à la fin de la
    // fonction ; la chaîne rendue est libérée par `take_pwstr`.
    let result =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(folder_ptr, &raw mut version) };
    if result.is_err() || version.is_null() {
        return None;
    }
    let version = webview2_com::take_pwstr(version);
    (!version.is_empty()).then_some(version)
}

/// Dossiers de runtime présents sur le disque (installation pour la machine, puis pour
/// l'utilisateur), de la version la plus récente à la plus ancienne.
fn installed_runtime_folders() -> Vec<PathBuf> {
    let roots = [
        std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
    ];
    let mut folders = Vec::new();
    for root in roots.into_iter().flatten() {
        let app_dir = root.join(r"Microsoft\EdgeWebView\Application");
        let Ok(entries) = std::fs::read_dir(&app_dir) else {
            continue;
        };
        let names = entries
            .filter_map(Result::ok)
            .filter(|e| e.path().join("msedgewebview2.exe").is_file())
            .filter_map(|e| e.file_name().into_string().ok());
        folders.extend(
            versions_newest_first(names)
                .into_iter()
                .map(|v| app_dir.join(v)),
        );
    }
    folders
}

/// Garde les noms de dossier qui sont des numéros de version (`158.0.4370.61`) et les trie
/// du plus récent au plus ancien.
fn versions_newest_first(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut versions: Vec<(Vec<u32>, String)> = names
        .filter_map(|name| {
            let parts: Option<Vec<u32>> = name.split('.').map(|p| p.parse().ok()).collect();
            parts.filter(|p| p.len() >= 2).map(|p| (p, name))
        })
        .collect();
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    versions.into_iter().map(|(_, name)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::versions_newest_first;

    fn noms(v: &[&str]) -> impl Iterator<Item = String> {
        v.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn trie_les_versions_numeriquement() {
        let triees = versions_newest_first(noms(&["158.0.4370.45", "158.0.4370.61", "99.0.1.2"]));
        assert_eq!(triees, ["158.0.4370.61", "158.0.4370.45", "99.0.1.2"]);
    }

    #[test]
    fn ignore_les_dossiers_qui_ne_sont_pas_des_versions() {
        let triees = versions_newest_first(noms(&[
            "SetupMetrics",
            "PlatformExperiencesHelper",
            "158.0.4370.61",
            "158",
            "1.x.2",
        ]));
        assert_eq!(triees, ["158.0.4370.61"]);
    }

    #[test]
    fn aucune_version() {
        assert_eq!(versions_newest_first(noms(&[])), Vec::<String>::new());
    }
}
