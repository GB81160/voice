//! Transcription des prises de parole d'une réunion, une à la fois, sur un thread
//! dédié, via le `TranscriptionManager` qu'utilise la dictée (un seul modèle ASR
//! chargé, jamais deux).
//!
//! La dictée garde la priorité. transcribe.cpp passe par une seule file FIFO
//! (`EngineSupervisor`) : une prise de parole déjà soumise ne peut donc pas être
//! doublée ; la réunion soumet donc une prise de parole à la fois, et jamais
//! pendant qu'une dictée enregistre ou décode. Une dictée qui démarre pendant le traitement d'une
//! prise de parole n'attend que celle-ci (20 s d'audio au plus). Une
//! annulation de dictée arrête aussi la prise de parole en cours
//! (`EngineSupervisor::cancel` arrête tout le travail en file) : la prise de parole est alors
//! relancée.

use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use super::blocks::Utterance;
use super::{emit_alert, format, sentences};
use super::{MeetingAlertKind, MeetingSegmentEvent, Shared, SEGMENT_EVENT};
use crate::managers::audio::AudioRecordingManager;
use crate::managers::transcription::TranscriptionManager;
use crate::voice::store::meetings::{self, SummaryState};
use crate::voice::store::VoiceStore;

/// Ce que le thread de capture envoie.
pub(super) enum Job {
    Utterance(Utterance),
    /// La réunion est finie : aucune prise de parole ne suivra.
    End,
}

/// Essais par prise de parole (une annulation de dictée, un rechargement du modèle).
const ATTEMPTS: u32 = 3;
/// Délai entre deux vérifications qu'une dictée tourne encore.
const DICTATION_POLL: Duration = Duration::from_millis(100);

/// Indique si une dictée enregistre, ou décode en direct.
fn dictation_busy(app: &AppHandle) -> bool {
    let recording = app
        .try_state::<Arc<AudioRecordingManager>>()
        .is_some_and(|rm| rm.is_recording());
    let decoding = app
        .try_state::<Arc<TranscriptionManager>>()
        .is_some_and(|tm| tm.is_streaming() || tm.stream_router().is_open());
    recording || decoding
}

fn wait_for_dictation(app: &AppHandle) {
    while dictation_busy(app) {
        thread::sleep(DICTATION_POLL);
    }
}

/// Transcrit une prise de parole, en cédant la place à la dictée avant chaque essai.
fn transcribe(app: &AppHandle, samples: &[f32]) -> Option<String> {
    let tm = app
        .try_state::<Arc<TranscriptionManager>>()?
        .inner()
        .clone();
    for attempt in 1..=ATTEMPTS {
        wait_for_dictation(app);
        // Charge le modèle si le minuteur d'inactivité l'a déchargé (sans effet sinon) ;
        // la transcription attend alors le chargement.
        tm.initiate_model_load(false);
        match tm.transcribe(samples.to_vec()) {
            Ok(text) => return Some(text),
            Err(e) => {
                tracing::warn!(target: "voice::meeting", essai = attempt, erreur = %e, "bloc non transcrit");
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
    None
}

/// L'alerte pour une prise de parole abandonnée à `start_ms` de la réunion.
fn gap_message(start_ms: i64) -> String {
    let at = format::timestamp(start_ms);
    let at = at.trim_start_matches('[').trim_end_matches(']');
    format!("Le passage de la réunion vers {at} n'a pas pu être transcrit. Son audio reste dans l'enregistrement.")
}

/// Tourne jusqu'à ce que la capture envoie [`Job::End`] (ou disparaisse), puis lance
/// le résumé si `meeting_stop` en a demandé un.
pub(super) fn run(app: &AppHandle, store: &Arc<VoiceStore>, shared: &Shared, jobs: &Receiver<Job>) {
    let meeting_id = shared.id;
    while let Ok(Job::Utterance(utterance)) = jobs.recv() {
        let text = transcribe(app, &utterance.samples);
        shared.add_pending(-1);
        let Some(text) = text else {
            tracing::error!(target: "voice::meeting", enonce = utterance.index, "énoncé abandonné après plusieurs échecs");
            emit_alert(
                app,
                meeting_id,
                MeetingAlertKind::TranscriptionGap,
                gap_message(utterance.start_ms),
            );
            continue;
        };
        let spans = if utterance.speech_ms.is_empty() {
            vec![(utterance.start_ms, utterance.end_ms)]
        } else {
            utterance.speech_ms.clone()
        };
        let timed = sentences::timed(&text, &spans);
        tracing::debug!(target: "voice::meeting", enonce = utterance.index, debut_ms = utterance.start_ms, phrases = timed.len(), "énoncé transcrit");
        for sentence in timed {
            let saved = store.conn().and_then(|conn| {
                meetings::add_segment(
                    &conn,
                    meeting_id,
                    sentence.start_ms,
                    sentence.end_ms,
                    &sentence.text,
                )
            });
            match saved {
                Ok(segment) => {
                    let _ = app.emit(
                        SEGMENT_EVENT,
                        MeetingSegmentEvent {
                            meeting_id,
                            segment,
                        },
                    );
                }
                Err(e) => {
                    tracing::error!(target: "voice::meeting", erreur = %e, "segment non enregistré");
                }
            }
        }
    }

    let wanted = store
        .conn()
        .and_then(|conn| meetings::get(&conn, meeting_id))
        .is_ok_and(|m| m.summary_state == SummaryState::Pending);
    if wanted {
        if let Err(e) = tauri::async_runtime::block_on(super::summarize(app, store, meeting_id)) {
            tracing::warn!(target: "voice::meeting", erreur = %e, "résumé automatique non produit");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_says_when_in_french() {
        assert_eq!(
            gap_message(754_000),
            "Le passage de la réunion vers 12:34 n'a pas pu être transcrit. Son audio reste dans l'enregistrement."
        );
        assert!(gap_message(3_723_000).contains("vers 1:02:03 "));
    }
}
