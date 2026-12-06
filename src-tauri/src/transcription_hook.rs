//! Hook utilisateur facultatif : `<app data dir>/hooks/transcription` reçoit sur
//! stdin le texte sur le point d'être collé, et c'est sa sortie stdout qui est collée à la place.

use anyhow::Context;
use log::error;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tauri::AppHandle;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Les hooks bloqués sont tués, pour qu'ils ne puissent pas laisser le pipeline coincé en « transcription ».
const HOOK_TIMEOUT: Duration = Duration::from_secs(30);

/// Renvoie la sortie du hook, ou `text` inchangé s'il n'y a pas de hook ou s'il
/// échoue. Abandonner le future tue le hook, donc les appelants peuvent l'annuler.
pub async fn apply(app: &AppHandle, text: String) -> String {
    let Ok(dir) = crate::portable::app_data_dir(app) else {
        return text;
    };
    let hook = dir.join("hooks").join("transcription");
    if text.is_empty() || !hook.is_file() {
        return text;
    }

    run(&hook, &text).await.unwrap_or_else(|e| {
        error!("Transcription hook failed, using original text: {:#}", e);
        text
    })
}

async fn run(hook: &Path, text: &str) -> anyhow::Result<String> {
    let mut child = Command::new(hook)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    // Écrit l'entrée tout en lisant la sortie, pour qu'aucun côté ne bloque sur un tube plein.
    // Les erreurs d'écriture sont ignorées : un hook peut se terminer sans lire son entrée.
    let mut stdin = child.stdin.take().context("stdin not piped")?;
    let write = async move {
        let _ = stdin.write_all(text.as_bytes()).await;
    };
    let (_, output) = tokio::time::timeout(HOOK_TIMEOUT, async {
        tokio::join!(write, child.wait_with_output())
    })
    .await
    .context("timed out")?;
    let output = output?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    anyhow::ensure!(
        output.status.success(),
        "exited with {}: {}",
        output.status,
        stderr.trim()
    );

    // Retire un saut de ligne final, pour que la sortie d'`echo` ne valide pas une ligne de terminal.
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.strip_suffix('\n').unwrap_or(&stdout).to_string())
}
