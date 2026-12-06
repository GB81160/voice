//! Recette seulement (feature `recette`, jamais dans le build livré) : remplace
//! l'audio du micro par une phrase de test lue dans un fichier WAV, pour que toute
//! la dictée (VAD, barre, transcription, nettoyage, collage) puisse être vérifiée sur une
//! machine dont les haut-parleurs n'atteignent pas le micro.
//!
//! `voice.exe --recette-wav=C:\chemin\phrase.wav` met la phrase en file dans
//! l'instance en cours ; l'enregistrement suivant l'entend à la place de la pièce, bloc par
//! bloc au rythme propre du micro, puis du silence jusqu'à l'arrêt de
//! l'enregistrement (la pièce ajouterait des mots à la phrase de test), puis de nouveau le vrai
//! micro.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

/// Préfixe de ligne de commande qui met une phrase en file.
pub const ARG_PREFIX: &str = "--recette-wav=";

/// Silence avant la phrase, pour que la VAD entende d'abord la pièce (16 kHz).
const LEAD_IN: usize = 8_000;

/// Silence après la phrase : `scripts/dicter.ps1` arrête l'enregistrement 1,3 s
/// après la fin de la phrase (16 kHz).
const TAIL: usize = 32_000;

static QUEUE: LazyLock<Mutex<VecDeque<f32>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

/// Met en file la phrase désignée par un argument `--recette-wav=`, s'il y en a un.
pub fn handle_args(args: &[String]) -> bool {
    let Some(path) = args.iter().find_map(|a| a.strip_prefix(ARG_PREFIX)) else {
        return false;
    };
    match crate::audio_toolkit::audio::decode_audio_file(Path::new(path)) {
        Ok(samples) => {
            let mut queue = QUEUE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.clear();
            queue.extend(std::iter::repeat_n(0.0, LEAD_IN));
            queue.extend(samples);
            queue.extend(std::iter::repeat_n(0.0, TAIL));
            log::info!(
                "recette : phrase de test en attente ({} échantillons)",
                queue.len()
            );
        }
        Err(e) => log::warn!("recette : phrase illisible : {e:#}"),
    }
    true
}

/// Remplace `chunk` par les prochains échantillons en file tant qu'il en reste.
pub fn substitute(chunk: &mut [f32]) {
    let mut queue = QUEUE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if queue.is_empty() {
        return;
    }
    for sample in chunk.iter_mut() {
        *sample = queue.pop_front().unwrap_or(0.0);
    }
}
