//! Transport partagé de téléchargement HTTP direct des modèles.
//!
//! Les anciens modèles par URL et les replis sur miroir Hugging Face utilisent ce module ;
//! l'orchestration propre à chaque source et la finalisation restent dans le module parent.

use super::{DownloadProgress, ModelManager, ProgressTarget};
use anyhow::Result;
use futures_util::StreamExt;
use hf_hub::api::tokio::CancellationToken;
use log::{info, warn};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};
use tauri::Emitter;

/// Limite sur l'établissement de la connexion des téléchargements HTTP directs (miroir + modèles par URL).
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Aucun en-tête, aucun octet de corps ni aucune progression hf-hub pendant ce délai signifie
/// que le transfert est coincé, pas lent : les téléchargements directs échouent (en gardant le
/// partiel pour la reprise) et les tentatives HF sont annulées par un chien de garde. Dans les deux
/// cas, la boucle de nouvel essai et le repli sur miroir prennent le relais au lieu de bloquer indéfiniment.
pub(super) const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Limitation du rythme des événements de progression pendant que les octets arrivent.
pub(super) const PROGRESS_THROTTLE: Duration = Duration::from_millis(100);

/// Intervalle de réémission quand aucun octet n'arrive, pour que le débit décroisse au lieu de se figer.
pub(super) const PROGRESS_TICK: Duration = Duration::from_secs(1);

/// Fenêtre de débit : lisse les tronçons parallèles en rafale de hf-hub, tout en montrant un ralentissement.
const RATE_WINDOW: Duration = Duration::from_secs(5);

/// Pas de débit tant que les octets n'ont pas circulé aussi longtemps ; les échantillons plus courts ne sont que du bruit de rafale.
const RATE_MIN_SPAN: Duration = Duration::from_secs(1);

/// Débit de transfert sur une fenêtre glissante, sans les octets repris et mesuré à partir
/// du premier octet reçu (pour que la connexion ne le tire pas vers le bas).
pub(super) struct RateMeter {
    start_bytes: u64,
    /// `(when, cumulative bytes)` ; l'élément de tête est l'ancre de la fenêtre. Vide
    /// jusqu'au premier échantillon au-delà de `start_bytes`.
    samples: VecDeque<(Instant, u64)>,
}

impl RateMeter {
    pub(super) fn new(start_bytes: u64) -> Self {
        Self {
            start_bytes,
            samples: VecDeque::new(),
        }
    }

    /// Enregistre le nombre cumulé d'octets à `now` et renvoie le débit en
    /// octets/s, ou `None` tant que les octets n'ont pas circulé pendant [`RATE_MIN_SPAN`].
    pub(super) fn sample(&mut self, bytes: u64, now: Instant) -> Option<f64> {
        if self.samples.is_empty() && bytes <= self.start_bytes {
            return None;
        }
        self.samples.push_back((now, bytes));
        // Garde un échantillon au début de la fenêtre ou avant, comme ancre.
        while self.samples.len() > 2
            && now.saturating_duration_since(self.samples[1].0) >= RATE_WINDOW
        {
            self.samples.pop_front();
        }
        let (anchor_at, anchor_bytes) = self.samples[0];
        let span = now.saturating_duration_since(anchor_at);
        if span < RATE_MIN_SPAN {
            return None;
        }
        Some(bytes.saturating_sub(anchor_bytes) as f64 / span.as_secs_f64())
    }
}

/// Décalage de début d'un en-tête `Content-Range: bytes <start>-<end>/<total>`.
fn content_range_start(value: &str) -> Option<u64> {
    let range = value.trim().strip_prefix("bytes")?.trim_start();
    range.split('-').next()?.trim().parse().ok()
}

/// Comment s'est terminé un appel à [`ModelManager::download_http_resumable`], l'annulation
/// étant une issue (partiel gardé, aucune erreur remontée) plutôt qu'un échec.
#[derive(Debug)]
pub(super) enum HttpDownloadOutcome {
    Completed,
    Cancelled,
}

/// Notifications annexes du téléchargeur HTTP avec reprise, découplées
/// de Tauri (l'enveloppe de production les traduit en événements de l'app) pour que
/// la logique de transport soit testable sans `AppHandle`.
enum HttpDownloadEvent<'a> {
    Progress(&'a DownloadProgress),
    VerificationStarted,
    VerificationCompleted,
}

impl ModelManager {
    /// Vérifie le SHA256 de `path` par rapport à `expected_sha256` (s'il est fourni).
    /// En cas de non-concordance ou d'erreur de lecture, le fichier partiel est supprimé et une erreur
    /// est renvoyée : la tentative de téléchargement suivante repart donc toujours d'un état propre.
    /// Quand `expected_sha256` vaut `None` (modèles perso de l'utilisateur), la vérification est sautée.
    fn verify_sha256(path: &Path, expected_sha256: Option<&str>, model_id: &str) -> Result<()> {
        let Some(expected) = expected_sha256 else {
            return Ok(());
        };
        match Self::compute_sha256(path) {
            Ok(actual) if actual == expected => {
                info!("SHA256 verified for model {}", model_id);
                Ok(())
            }
            Ok(actual) => {
                warn!(
                    "SHA256 mismatch for model {}: expected {}, got {}",
                    model_id, expected, actual
                );
                let _ = fs::remove_file(path);
                Err(anyhow::anyhow!(
                    "Download verification failed for model {}: file is corrupt. Please retry.",
                    model_id
                ))
            }
            Err(e) => {
                let _ = fs::remove_file(path);
                Err(anyhow::anyhow!(
                    "Failed to verify download for model {}: {}. Please retry.",
                    model_id,
                    e
                ))
            }
        }
    }

    /// Calcule l'empreinte SHA256 hexadécimale d'un fichier, en le lisant par blocs de 64 Ko pour supporter les gros modèles.
    fn compute_sha256(path: &Path) -> Result<String> {
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; 65536];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        Ok(format!("{:x}", hasher.finalize()))
    }

    /// Émet les événements de vérification autour d'un contrôle sha256 bloquant de `path`.
    /// En cas de non-concordance, `verify_sha256` supprime le fichier : la tentative suivante (ou
    /// la source suivante) repart donc propre. Un hash `None` saute le contrôle (modèles perso).
    async fn verify_file_with_events(
        model_id: &str,
        path: &Path,
        expected_sha256: Option<&str>,
        emit: &(dyn Fn(HttpDownloadEvent<'_>) + Send + Sync),
    ) -> Result<()> {
        emit(HttpDownloadEvent::VerificationStarted);
        let path = path.to_path_buf();
        let expected = expected_sha256.map(str::to_string);
        let id = model_id.to_string();
        tokio::task::spawn_blocking(move || Self::verify_sha256(&path, expected.as_deref(), &id))
            .await
            .map_err(|e| anyhow::anyhow!("SHA256 task panicked: {}", e))??;
        emit(HttpDownloadEvent::VerificationCompleted);
        Ok(())
    }

    /// [`Self::download_http_resumable_with_events`] branché sur le bus d'événements
    /// Tauri : le point d'entrée de production.
    pub(super) async fn download_http_resumable(
        &self,
        target: &ProgressTarget,
        url: &str,
        partial_path: &Path,
        expected_size: Option<u64>,
        expected_sha256: Option<&str>,
        cancel_token: &CancellationToken,
    ) -> Result<HttpDownloadOutcome> {
        let app_handle = self.app_handle.clone();
        let id = target.model_id.clone();
        Self::download_http_resumable_with_events(
            &target.model_id,
            url,
            partial_path,
            expected_size,
            expected_sha256,
            cancel_token,
            &move |event| {
                let _ = match event {
                    HttpDownloadEvent::Progress(progress) => app_handle.emit(
                        "model-download-progress",
                        target.progress(
                            progress.downloaded,
                            progress.total,
                            progress.bytes_per_sec,
                        ),
                    ),
                    HttpDownloadEvent::VerificationStarted => {
                        app_handle.emit("model-verification-started", &id)
                    }
                    HttpDownloadEvent::VerificationCompleted => {
                        app_handle.emit("model-verification-completed", &id)
                    }
                };
            },
        )
        .await
    }

    /// L'unique téléchargeur HTTP avec reprise, partagé par le repli sur miroir et les
    /// modèles issus d'une URL : récupère `url` dans `partial_path` en reprenant ce qui
    /// s'y trouve déjà, et laisse des octets vérifiés dans `partial_path` en cas de succès ;
    /// finaliser (renommer, extraire) revient à l'appelant. Reçoit les notifications de
    /// progression et de vérification par un callback au lieu de toucher à Tauri, pour que
    /// le comportement face aux pannes décrit ci-dessous soit éprouvé par des tests contre un
    /// serveur sur socket local.
    ///
    /// Propriétés de robustesse, dans l'ordre où les modes de panne apparaissent :
    /// - un partiel déjà à la taille attendue (plantage entre la fin et la
    ///   finalisation) est vérifié et accepté au lieu de demander au serveur
    ///   `Range: bytes=<EOF>-` et de boucler sur 416 indéfiniment ; un partiel trop gros est
    ///   supprimé ; un 416 reçu en direct ne termine le partiel que si un hash peut le
    ///   prouver, et l'efface sinon
    /// - l'établissement de la connexion et chaque bloc du corps sont limités par
    ///   [`HTTP_CONNECT_TIMEOUT`] / [`DOWNLOAD_STALL_TIMEOUT`] et en concurrence avec le
    ///   jeton d'annulation : un transfert coincé ne peut ni bloquer le téléchargement
    ///   indéfiniment, ni ignorer une annulation
    /// - un 200 en réponse à une requête Range (le serveur l'a ignorée) repart de zéro
    ///   au lieu d'ajouter tout le fichier au partiel ; un 206 doit commencer
    ///   exactement à notre décalage, sinon le partiel est jeté
    /// - un serveur qui annonce ou envoie plus que la taille attendue est coupé
    ///   au premier octet en trop, sans attendre qu'il ferme le flux
    /// - les octets finaux sont contrôlés par rapport à `expected_size` (catalogue, ou
    ///   content-length si inconnue) et à `expected_sha256` avant de rendre la main
    async fn download_http_resumable_with_events(
        model_id: &str,
        url: &str,
        partial_path: &Path,
        expected_size: Option<u64>,
        expected_sha256: Option<&str>,
        cancel_token: &CancellationToken,
        emit: &(dyn Fn(HttpDownloadEvent<'_>) + Send + Sync),
    ) -> Result<HttpDownloadOutcome> {
        let mut resume_from = partial_path.metadata().map(|m| m.len()).unwrap_or(0);

        if let Some(expected) = expected_size {
            if resume_from > expected {
                let _ = fs::remove_file(partial_path);
                resume_from = 0;
            } else if resume_from == expected && expected > 0 {
                info!(
                    "Partial download of {} is already full-size; verifying",
                    model_id
                );
                Self::verify_file_with_events(model_id, partial_path, expected_sha256, emit)
                    .await?;
                return Ok(HttpDownloadOutcome::Completed);
            }
        }

        if resume_from > 0 {
            info!(
                "Resuming download of {} from byte {}",
                model_id, resume_from
            );
        } else {
            info!("Starting fresh download of {} from {}", model_id, url);
        }

        let client = reqwest::Client::builder()
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .build()?;
        let mut request = client.get(url);
        if resume_from > 0 {
            request = request.header("Range", format!("bytes={}-", resume_from));
        }
        let response = tokio::select! {
            r = tokio::time::timeout(DOWNLOAD_STALL_TIMEOUT, request.send()) => r
                .map_err(|_| anyhow::anyhow!(
                    "no response within {}s from {}",
                    DOWNLOAD_STALL_TIMEOUT.as_secs(), url
                ))??,
            _ = cancel_token.cancelled() => return Ok(HttpDownloadOutcome::Cancelled),
        };

        // Un 416 à notre requête Range signifie que son début est à la fin de l'objet
        // ou au-delà. Avec une taille de catalogue en main, cela ne peut vouloir dire que
        // l'objet du serveur est *plus petit* que prévu (un partiel complet n'émet jamais
        // de requête, cas traité plus haut), et sans hash il n'y a aucun signal de
        // confiance pour valider le partiel : les deux cas repartent propres. Seul un hash
        // peut vraiment terminer un partiel ici. Sans Range en cours, un 416 n'est
        // qu'un serveur défaillant, que le contrôle générique du statut plus bas rejette.
        if resume_from > 0 && response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            if expected_size.is_some() || expected_sha256.is_none() {
                let _ = fs::remove_file(partial_path);
                return Err(anyhow::anyhow!(
                    "server object ends before the expected size (HTTP 416)"
                ));
            }
            Self::verify_file_with_events(model_id, partial_path, expected_sha256, emit).await?;
            return Ok(HttpDownloadOutcome::Completed);
        }
        // Un 200 à une requête Range signifie que le serveur l'a ignorée et envoie
        // le fichier entier ; l'ajouter au partiel corromprait le modèle.
        if resume_from > 0 && response.status() == reqwest::StatusCode::OK {
            let _ = fs::remove_file(partial_path);
            resume_from = 0;
        }
        if !response.status().is_success() {
            return Err(anyhow::anyhow!(
                "server returned HTTP {}",
                response.status()
            ));
        }
        // Sur un 206, on fait confiance mais on vérifie le décalage : une réponse qui ne commence
        // pas exactement à la fin de notre partiel corromprait le fichier en silence à l'ajout.
        if resume_from > 0 && response.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            let starts_at = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(content_range_start);
            if starts_at != Some(resume_from) {
                let _ = fs::remove_file(partial_path);
                return Err(anyhow::anyhow!(
                    "server returned Content-Range starting at {:?}, expected {}",
                    starts_at,
                    resume_from
                ));
            }
        }
        // Quand le catalogue épingle la taille, un serveur qui annonce un autre
        // total se comporte déjà mal : on rejette avant d'écrire quoi que ce soit.
        if let (Some(expected), Some(len)) = (expected_size, response.content_length()) {
            if resume_from + len != expected {
                return Err(anyhow::anyhow!(
                    "server advertises {} bytes, expected {}",
                    resume_from + len,
                    expected
                ));
            }
        }

        let known_total =
            expected_size.or_else(|| response.content_length().map(|l| resume_from + l));
        let total_size = known_total.unwrap_or(0);
        let mut downloaded = resume_from;
        let mut file = if resume_from > 0 {
            std::fs::OpenOptions::new()
                .append(true)
                .open(partial_path)?
        } else {
            std::fs::File::create(partial_path)?
        };

        let emit_progress = |downloaded: u64, bytes_per_sec: Option<f64>| {
            emit(HttpDownloadEvent::Progress(&DownloadProgress {
                model_id: model_id.to_string(),
                downloaded,
                total: total_size,
                percentage: if total_size > 0 {
                    (downloaded as f64 / total_size as f64) * 100.0
                } else {
                    0.0
                },
                bytes_per_sec,
            }));
        };
        // Initialisé au décalage de reprise (après l'éventuelle remise à zéro sur 200 plus haut),
        // pour que seuls les octets de cette réponse comptent dans le débit.
        let mut rate = RateMeter::new(downloaded);
        emit_progress(downloaded, None);

        let mut last_emit = Instant::now();
        // Une échéance plutôt qu'un délai par sondage : la branche tick ci-dessous
        // relance le select chaque seconde, ce qui ne doit pas remettre l'horloge à zéro.
        let mut stall_deadline = tokio::time::Instant::now() + DOWNLOAD_STALL_TIMEOUT;
        let mut tick =
            tokio::time::interval_at(tokio::time::Instant::now() + PROGRESS_TICK, PROGRESS_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut stream = response.bytes_stream();
        loop {
            let chunk = tokio::select! {
                c = tokio::time::timeout_at(stall_deadline, stream.next()) => match c {
                    // Bloqué en plein corps : on garde le partiel pour la reprise.
                    Err(_) => return Err(anyhow::anyhow!(
                        "transfer stalled: no data for {}s",
                        DOWNLOAD_STALL_TIMEOUT.as_secs()
                    )),
                    Ok(None) => break,
                    Ok(Some(chunk)) => chunk?,
                },
                _ = cancel_token.cancelled() => {
                    // On garde le partiel pour la reprise ; l'appelant gère le nettoyage de l'état.
                    return Ok(HttpDownloadOutcome::Cancelled);
                }
                _ = tick.tick() => {
                    if last_emit.elapsed() >= PROGRESS_TICK {
                        let now = Instant::now();
                        emit_progress(downloaded, rate.sample(downloaded, now));
                        last_emit = now;
                    }
                    continue;
                }
            };
            stall_deadline = tokio::time::Instant::now() + DOWNLOAD_STALL_TIMEOUT;
            // Un serveur non fiable ne doit pas pouvoir remplir le disque : on coupe le
            // transfert au premier octet au-delà du total connu au lieu de lui
            // faire confiance pour fermer le flux un jour. Tout ce qui a été écrit
            // jusqu'ici est souillé par un serveur dont la faute est prouvée : on l'efface.
            if let Some(cap) = known_total {
                if downloaded + chunk.len() as u64 > cap {
                    drop(file);
                    let _ = fs::remove_file(partial_path);
                    return Err(anyhow::anyhow!(
                        "server sent more than the expected {} bytes",
                        cap
                    ));
                }
            }
            file.write_all(&chunk)?;
            downloaded += chunk.len() as u64;
            if last_emit.elapsed() >= PROGRESS_THROTTLE {
                let now = Instant::now();
                emit_progress(downloaded, rate.sample(downloaded, now));
                last_emit = now;
            }
        }
        file.flush()?;
        drop(file);
        emit_progress(downloaded, rate.sample(downloaded, Instant::now()));

        if let Some(expected) = known_total {
            let actual = partial_path.metadata()?.len();
            if actual != expected {
                let _ = fs::remove_file(partial_path);
                return Err(anyhow::anyhow!(
                    "download incomplete: expected {} bytes, got {}",
                    expected,
                    actual
                ));
            }
        }

        // L'empreinte du catalogue est l'ancre de confiance : pour un miroir (un hôte non
        // fiable), c'est cette vérification qui rend le repli sûr.
        Self::verify_file_with_events(model_id, partial_path, expected_sha256, emit).await?;
        Ok(HttpDownloadOutcome::Completed)
    }
}

#[cfg(test)]
mod tests;
