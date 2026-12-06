//! Précision des temps sur de la vraie parole : les phrases de test de `.cache/fixtures`
//! disposées sur une piste de deux minutes avec des silences de durées connues, coupées par le
//! vrai détecteur Silero, transcrites par un vrai modèle ASR, et le `start_ms` de chaque phrase
//! comparé à l'endroit où elle commence vraiment sur la piste.
//!
//! Lancement (depuis `src-tauri`, après `cargo build` pour l'exe du worker) :
//! `VOICE_TRANSCRIBE_WORKER_EXE=target/debug/voice.exe
//!  VOICE_TEST_ASR_MODEL=../.cache/bench-models/parakeet-tdt-0.6b-v3-Q8_0.gguf
//!  cargo test --lib voice::meeting::real_audio_tests -- --ignored --nocapture
//!  --test-threads=1`

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::path::PathBuf;

use transcribe_cpp::{Backend, RunOptions};

use super::blocks::{samples_for_ms, Utterance, UtteranceCutter};
use super::sentences;
use crate::audio_toolkit::{read_wav_samples, SileroVad};
use crate::engine_supervisor::{DeviceSelector, EngineSupervisor, LoadSpec};

/// Ce que `managers::audio::create_detector` donne à Silero (inutilisé par l'évaluation).
const SILERO_THRESHOLD: f32 = 0.3;
/// Silence avant la première phrase.
const LEAD_MS: u64 = 3_500;
/// Un bref son dans ce silence, que le détecteur prend pour de la parole (un
/// clic à l'ouverture d'un micro, une toux) : début, fin, en ms. Il ne doit jamais
/// faire démarrer la phrase qui suit 2,8 s plus tard (rattaché à sa prise de parole,
/// sous les 3 s pendant lesquelles une prise de parole courte attend la suivante).
const NOISE_MS: (u64, u64) = (500, 750);
/// Chaque fixture, puis le silence qui la suit. Les silences courts (moins de 600 ms)
/// réunissent des phrases en une seule prise de parole ; la suite de `snippet-seul` à `entree`
/// dépasse 20 s sans pause de 600 ms (le plafond) ; les 25 s de silence après
/// `extrait` ne doivent jamais être transcrites.
const LAYOUT: &[(&str, u64)] = &[
    ("phrase-15s", 300),
    ("courte", 450),
    ("commande", 8_000),
    ("snippet-seul", 150),
    ("dico-seokey", 150),
    ("dico-surecart", 150),
    ("dico-marque", 150),
    ("snippet-lien", 150),
    ("correction-orale", 150),
    ("dico-hebergeur", 150),
    ("entree", 14_000),
    ("extrait", 25_000),
    ("liste", 500),
    ("prompt", 2_000),
    ("snippet-mail", 15_000),
];
/// Fenêtre d'analyse pour la référence d'énergie (10 ms).
const WINDOW: usize = 160;
/// Une valeur RMS au-dessus de celle-ci est de la parole, pour la référence seulement (-40 dBFS).
const SPEECH_RMS: f32 = 0.01;
/// Gardé autour de la parole de chaque phrase quand elle est placée sur la piste.
const PAD_MS: u64 = 50;
/// Le critère du jalon 5.
const MAX_ERROR_MS: i64 = 2_000;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn rms(window: &[f32]) -> f32 {
    (window.iter().map(|s| s * s).sum::<f32>() / window.len().max(1) as f32).sqrt()
}

/// Fenêtres de parole de `samples` : (première, dernière) fenêtre forte, et les débuts
/// (en fenêtres) de ses `sentences` phrases, après les plus longues pauses.
fn reference(samples: &[f32], sentences: usize) -> (usize, usize, Vec<usize>) {
    let loud: Vec<bool> = samples
        .chunks(WINDOW)
        .map(|w| rms(w) > SPEECH_RMS)
        .collect();
    let first = loud.iter().position(|&l| l).unwrap_or(0);
    let last = loud.iter().rposition(|&l| l).unwrap_or(loud.len() - 1);
    // Pauses de 150 ms ou plus à l'intérieur de la parole : (fin, durée).
    let mut pauses = Vec::new();
    let mut run = 0;
    for (i, &l) in loud.iter().enumerate().take(last + 1).skip(first) {
        if l {
            if run >= 15 {
                pauses.push((i, run));
            }
            run = 0;
        } else {
            run += 1;
        }
    }
    pauses.sort_by_key(|&(_, length)| std::cmp::Reverse(length));
    let mut starts: Vec<usize> = pauses
        .iter()
        .take(sentences.saturating_sub(1))
        .map(|&(end, _)| end)
        .collect();
    starts.push(first);
    starts.sort_unstable();
    (first, last, starts)
}

/// Une phrase de référence et l'endroit où elle commence sur la piste.
struct Known {
    text: String,
    at_ms: i64,
}

/// Bruit faible déterministe (-66 dBFS), pour que les silences ne soient pas un zéro numérique.
fn noise(len: usize) -> Vec<f32> {
    let mut state: u32 = 0x1234_5678;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (f64::from(state >> 8) / f64::from(1u32 << 24) - 0.5) as f32 * 0.001
        })
        .collect()
}

fn track() -> (Vec<f32>, Vec<Known>, (i64, i64)) {
    let dir = root().join(".cache").join("fixtures");
    let mut track = vec![0.0; samples_for_ms(LEAD_MS)];
    let mut known = Vec::new();
    let mut long_silence = (0, 0);
    let pad = samples_for_ms(PAD_MS);
    for &(name, silence_ms) in LAYOUT {
        let samples = read_wav_samples(dir.join(format!("{name}.wav"))).expect("fixture");
        let text = std::fs::read_to_string(dir.join(format!("{name}.ref.txt"))).expect("ref");
        let refs = sentences::split(text.trim_start_matches('\u{feff}').trim());
        let (first, last, starts) = reference(&samples, refs.len());
        let from = (first * WINDOW).saturating_sub(pad);
        let to = ((last + 1) * WINDOW + pad).min(samples.len());
        let placed = track.len();
        for (sentence, start) in refs.into_iter().zip(starts) {
            known.push(Known {
                text: sentence.text,
                at_ms: ((placed + start * WINDOW - from) as u64 * 1000 / 16_000) as i64,
            });
        }
        track.extend_from_slice(&samples[from..to]);
        if silence_ms > 20_000 {
            let at = (track.len() as u64 * 1000 / 16_000) as i64;
            long_silence = (at, at + silence_ms as i64);
        }
        track.extend(std::iter::repeat_n(0.0, samples_for_ms(silence_ms)));
    }
    let hiss = noise(track.len());
    for (s, n) in track.iter_mut().zip(hiss) {
        *s += n;
    }
    // Le son : un quart de seconde découpé dans une voix, à la moitié de son niveau
    // (un bruit blanc n'est pas de la parole pour Silero, un fragment de voix si).
    let (from, to) = (samples_for_ms(NOISE_MS.0), samples_for_ms(NOISE_MS.1));
    let voice = read_wav_samples(dir.join("courte.wav")).expect("fixture");
    let onset = samples_for_ms(150);
    for (s, v) in track[from..to].iter_mut().zip(&voice[onset..]) {
        *s += v * 0.5;
    }
    (track, known, long_silence)
}

fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// La piste coupée par le vrai détecteur Silero, alimenté par tranches de 100 ms comme le
/// fait le thread de capture.
fn cut(track: &[f32]) -> Vec<Utterance> {
    let vad = SileroVad::new(
        root()
            .join("src-tauri")
            .join("resources")
            .join("models")
            .join("silero-vad-v6.2-F32.gguf"),
        SILERO_THRESHOLD,
    )
    .expect("silero");
    let mut cutter = UtteranceCutter::new(Some(Box::new(vad)));
    let mut utterances = Vec::new();
    for piece in track.chunks(1_600) {
        utterances.extend(cutter.push(piece));
    }
    utterances.extend(cutter.finish());
    utterances
}

/// Chaque prise de parole transcrite seule, puis coupée en phrases datées, comme le
/// fait le thread de transcription.
fn transcribe(model: PathBuf, utterances: &[Utterance]) -> Vec<sentences::TimedSentence> {
    let engine = EngineSupervisor::new(true);
    engine
        .load(LoadSpec {
            path: model,
            backend: Backend::Auto,
            device: DeviceSelector::Auto,
        })
        .expect("load");
    let run = RunOptions {
        language: Some("fr".to_owned()),
        ..Default::default()
    };
    let mut timed = Vec::new();
    for u in utterances {
        let text = engine
            .transcribe(u.samples.clone(), run.clone())
            .expect("transcribe")
            .text;
        println!(
            "énoncé {:>2} : {:>6}..{:>6} ms ({:>5} ms), parole {:?}",
            u.index,
            u.start_ms,
            u.end_ms,
            u.end_ms - u.start_ms,
            u.speech_ms
        );
        let spans = if u.speech_ms.is_empty() {
            vec![(u.start_ms, u.end_ms)]
        } else {
            u.speech_ms.clone()
        };
        for t in sentences::timed(&text, &spans) {
            println!("    {:>6}..{:>6} ms  {}", t.start_ms, t.end_ms, t.text);
            timed.push(t);
        }
    }
    timed
}

/// À quel point la phrase transcrite `got` correspond à la référence `wanted` : leur
/// similarité d'édition, ou la part des mots de la référence qu'elle contient quand le
/// modèle a réuni la référence avec sa voisine.
fn similarity(wanted: &str, got: &str) -> f64 {
    let words: Vec<&str> = wanted.split_whitespace().collect();
    let found = words
        .iter()
        .filter(|w| got.split_whitespace().any(|g| g == **w))
        .count();
    let held = found as f64 / words.len().max(1) as f64;
    strsim::normalized_levenshtein(wanted, got).max(held)
}

/// Pour chaque phrase de référence, dans l'ordre, la phrase transcrite à laquelle elle
/// correspond et à quel point : l'appariement dans l'ordre avec la meilleure similarité
/// totale (une phrase dite deux fois correspond à chaque fois qu'elle a été dite ; deux
/// références peuvent partager une phrase que le modèle n'a pas séparée).
fn align(wanted: &[String], got: &[String]) -> Vec<(usize, f64)> {
    let (n, m) = (wanted.len(), got.len());
    assert!(m > 0, "aucune phrase transcrite");
    let sim: Vec<Vec<f64>> = wanted
        .iter()
        .map(|w| got.iter().map(|g| similarity(w, g)).collect())
        .collect();
    // score[i][j] : meilleur total avec la référence i sur la phrase j.
    let mut score = vec![vec![0.0; m]; n];
    let mut from = vec![vec![0; m]; n];
    for i in 0..n {
        for j in 0..m {
            let (best, at) = if i == 0 {
                (0.0, 0)
            } else {
                (0..=j)
                    .map(|p| (score[i - 1][p], p))
                    .fold((f64::MIN, 0), |a, b| if b.0 > a.0 { b } else { a })
            };
            score[i][j] = best + sim[i][j];
            from[i][j] = at;
        }
    }
    let mut j = (0..m).fold(0, |a, b| {
        if score[n - 1][b] > score[n - 1][a] {
            b
        } else {
            a
        }
    });
    let mut out = vec![(0, 0.0); n];
    for i in (0..n).rev() {
        out[i] = (j, sim[i][j]);
        j = from[i][j];
    }
    out
}

#[test]
#[ignore = "needs a worker exe, an ASR model and the fixtures"]
fn sentences_start_within_two_seconds_on_real_speech() {
    let model = std::env::var_os("VOICE_TEST_ASR_MODEL").map_or_else(
        || {
            root()
                .join(".cache")
                .join("bench-models")
                .join("parakeet-tdt-0.6b-v3-Q8_0.gguf")
        },
        PathBuf::from,
    );
    assert!(
        std::env::var_os("VOICE_TRANSCRIBE_WORKER_EXE").is_some(),
        "set VOICE_TRANSCRIBE_WORKER_EXE"
    );
    let (track, known, long_silence) = track();
    println!(
        "piste : {:.1} s, {} phrases de référence, modèle {}",
        track.len() as f64 / 16_000.0,
        known.len(),
        model.display()
    );

    let utterances = cut(&track);
    let timed = transcribe(model, &utterances);

    // Rien dans le long silence (au-delà de la marge qui l'entoure).
    for u in &utterances {
        assert!(
            u.end_ms <= long_silence.0 + 1_000 || u.start_ms >= long_silence.1 - 1_000,
            "énoncé {} dans le silence {long_silence:?}",
            u.index
        );
        assert!(
            u.end_ms - u.start_ms <= 20_500,
            "énoncé {} trop long",
            u.index
        );
    }

    let wanted: Vec<String> = known.iter().map(|k| normalized(&k.text)).collect();
    let got: Vec<String> = timed.iter().map(|t| normalized(&t.text)).collect();
    let mut worst = 0;
    let mut errors = Vec::new();
    for (k, (index, similarity)) in known.iter().zip(align(&wanted, &got)) {
        let t = &timed[index];
        let error = t.start_ms - k.at_ms;
        worst = worst.max(error.abs());
        errors.push(error.abs());
        println!(
            "réf {:>6} ms  sortie {:>6} ms  écart {:>+6} ms  similarité {similarity:.2}  {}",
            k.at_ms, t.start_ms, error, k.text
        );
        assert!(similarity > 0.5, "phrase introuvable : {}", k.text);
    }
    errors.sort_unstable();
    println!(
        "{} énoncés, {} phrases transcrites ; écart médian {} ms, pire {} ms",
        utterances.len(),
        timed.len(),
        errors[errors.len() / 2],
        worst
    );
    assert!(worst < MAX_ERROR_MS, "écart maximal {worst} ms");
}
