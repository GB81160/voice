//! Découpe de l'audio mixé de la réunion en prises de parole pour la transcription.
//!
//! Une prise de parole est une parole continue terminée par une pause d'au moins
//! [`PAUSE_MS`], trouvée par le détecteur d'activité vocale que la dictée utilise déjà
//! pour le découpage des longues dictées (probabilités et seuils de Silero, via
//! `audio_toolkit::chunking::speech_segments`). Règles :
//!
//! - au plus [`MAX_MS`] : un passage plus long est coupé à sa plus longue pause (ou,
//!   s'il n'y en a pas, à [`MAX_MS`]) ;
//! - une prise de parole de moins de [`MIN_MS`] attend la suivante et part avec elle,
//!   sauf si rien ne suit dans les [`SHORT_WAIT_MS`] ;
//! - [`MARGIN_MS`] d'audio sont gardées autour de la parole, jamais sur une
//!   voisine : les coupes tombent dans le silence, donc les prises de parole ne se chevauchent pas ;
//! - le silence seul n'est jamais confié à la transcription.
//!
//! Les temps comptent les échantillons du flux mixé, celui écrit dans le fichier
//! FLAC, depuis le début de la réunion.

use std::ops::Range;

use super::SAMPLE_RATE;
use crate::audio_toolkit::chunking::speech_segments;
use crate::audio_toolkit::vad::SpeechScorer;

/// Une pause de cette durée termine une prise de parole.
pub const PAUSE_MS: u64 = 600;
/// Prise de parole la plus longue.
pub const MAX_MS: u64 = 20_000;
/// Les prises de parole plus courtes partent avec la suivante.
pub const MIN_MS: u64 = 1_500;
/// Audio gardé avant et après la parole.
pub const MARGIN_MS: u64 = 200;
/// Durée pendant laquelle une prise de parole courte attend une suivante.
pub const SHORT_WAIT_MS: u64 = 3_000;
/// Silence gardé à la fin du tampon tant que personne ne parle, pour que le début
/// de la parole suivante ne soit pas perdu.
const IDLE_KEEP_MS: u64 = 1_000;
/// Taille de trame utilisée quand aucun détecteur n'a pu être chargé (chaque trame compte comme
/// de la parole : la réunion est alors coupée toutes les [`MAX_MS`]).
const FALLBACK_FRAME: usize = 512;

/// Échantillons contenus dans `ms` millisecondes à [`SAMPLE_RATE`].
#[must_use]
pub fn samples_for_ms(ms: u64) -> usize {
    usize::try_from(ms * u64::from(SAMPLE_RATE) / 1000).unwrap_or(usize::MAX)
}

/// Millisecondes de `samples` échantillons à [`SAMPLE_RATE`].
#[must_use]
pub fn ms_for_samples(samples: u64) -> i64 {
    i64::try_from(samples * 1000 / u64::from(SAMPLE_RATE)).unwrap_or(i64::MAX)
}

/// Une prise de parole en audio mono 16 kHz, datée depuis le début de la réunion.
#[derive(Debug, Clone, PartialEq)]
pub struct Utterance {
    /// 0 pour la première prise de parole.
    pub index: u64,
    /// Bornes de `samples`, marges comprises.
    pub start_ms: i64,
    pub end_ms: i64,
    /// Où se trouve la parole à l'intérieur, dans l'ordre : ce sur quoi les temps des phrases sont répartis.
    pub speech_ms: Vec<(i64, i64)>,
    pub samples: Vec<f32>,
}

/// Ce qu'il faut faire du début du tampon, en échantillons depuis son début.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cut {
    /// Audio à transcrire, marges comprises (`None` : silence seulement).
    audio: Option<Range<usize>>,
    /// La parole à l'intérieur de `audio`.
    speech: Vec<Range<usize>>,
    /// Tout ce qui précède est traité.
    drop_to: usize,
}

/// Coupe pour une prise de parole `start..` qui a dépassé [`MAX_MS`] sans longue
/// pause : au milieu de sa plus longue pause, sinon à [`MAX_MS`].
fn capped(segments: &[Range<usize>], start: usize) -> Cut {
    let limit = start + samples_for_ms(MAX_MS);
    let min = start + samples_for_ms(MIN_MS);
    let margin = samples_for_ms(MARGIN_MS);
    let mut best: Option<(usize, usize)> = None; // (écart, index du segment précédent)
    for (i, pair) in segments.windows(2).enumerate() {
        let gap = pair[1].start.saturating_sub(pair[0].end);
        let middle = pair[0].end + gap / 2;
        if middle > min && middle < limit && best.is_none_or(|(g, _)| gap > g) {
            best = Some((gap, i));
        }
    }
    if let Some((gap, i)) = best {
        let middle = segments[i].end + gap / 2;
        return Cut {
            audio: Some(start.saturating_sub(margin)..(segments[i].end + margin).min(middle)),
            speech: segments[..=i].to_vec(),
            drop_to: middle,
        };
    }
    let speech = segments
        .iter()
        .filter(|s| s.start < limit)
        .map(|s| s.start..s.end.min(limit))
        .collect();
    Cut {
        audio: Some(start.saturating_sub(margin)..limit),
        speech,
        drop_to: limit,
    }
}

/// La coupe suivante dans un tampon dont les `scored` premiers échantillons ont la parole
/// `segments` (dans l'ordre), ou `None` pour attendre plus d'audio. `finishing` :
/// la réunion est finie, tout ce qui reste part.
fn next_cut(segments: &[Range<usize>], scored: usize, finishing: bool) -> Option<Cut> {
    let Some(first) = segments.first() else {
        let keep = samples_for_ms(IDLE_KEEP_MS);
        let drop_to = if finishing {
            scored
        } else {
            scored.saturating_sub(keep)
        };
        return (drop_to > 0).then_some(Cut {
            audio: None,
            speech: Vec::new(),
            drop_to,
        });
    };
    let start = first.start;
    let pause = samples_for_ms(PAUSE_MS);
    let max = samples_for_ms(MAX_MS);
    let min = samples_for_ms(MIN_MS);
    let margin = samples_for_ms(MARGIN_MS);
    for (i, segment) in segments.iter().enumerate() {
        let end = segment.end;
        if end - start > max {
            return Some(capped(segments, start));
        }
        let next = segments.get(i + 1).map(|s| s.start);
        let gap = next.unwrap_or(scored).saturating_sub(end);
        let closes = (finishing && next.is_none()) || gap >= pause;
        if !closes {
            continue;
        }
        let long_enough = end - start >= min;
        let alone = next.is_none() && (finishing || gap >= samples_for_ms(SHORT_WAIT_MS));
        if long_enough || alone {
            // La marge ne dépasse jamais le milieu de la pause.
            let limit = next.map_or(scored, |n| end + (n - end) / 2);
            let audio_end = (end + margin).min(limit).max(end);
            return Some(Cut {
                audio: Some(start.saturating_sub(margin)..audio_end),
                speech: segments[..=i].to_vec(),
                drop_to: audio_end.min(scored),
            });
        }
        // Trop courte : elle part avec la prise de parole suivante.
    }
    (scored - start > max).then(|| capped(segments, start))
}

/// Découpe un flux d'échantillons en prises de parole au fil de son arrivée. Garde au plus
/// environ [`MAX_MS`] plus [`SHORT_WAIT_MS`] d'audio.
pub struct UtteranceCutter {
    /// `None` quand aucun détecteur n'a pu être chargé.
    scorer: Option<Box<dyn SpeechScorer>>,
    frame: usize,
    /// Échantillons à partir de `buffer_start`.
    buffer: Vec<f32>,
    buffer_start: u64,
    /// Une probabilité par trame entière de `buffer`.
    probs: Vec<f32>,
    /// L'audio avant cet échantillon a déjà été distribué.
    emitted_until: u64,
    next_index: u64,
}

impl UtteranceCutter {
    /// Un découpeur qui évalue la parole avec `scorer` (`None` : pas de détecteur, chaque
    /// trame compte comme de la parole).
    #[must_use]
    pub fn new(scorer: Option<Box<dyn SpeechScorer>>) -> Self {
        let frame = scorer
            .as_ref()
            .map_or(FALLBACK_FRAME, |s| s.frame_samples().max(1));
        Self {
            scorer,
            frame,
            buffer: Vec::new(),
            buffer_start: 0,
            probs: Vec::new(),
            emitted_until: 0,
            next_index: 0,
        }
    }

    /// Ajoute `samples` ; renvoie les prises de parole qu'ils complètent.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Utterance> {
        self.buffer.extend_from_slice(samples);
        self.score();
        self.cut(false)
    }

    /// Tout ce qui reste, à la fin de la réunion.
    pub fn finish(&mut self) -> Vec<Utterance> {
        let partial = self.buffer.len() % self.frame;
        if partial > 0 {
            let real = self.buffer.len();
            self.buffer.resize(real + self.frame - partial, 0.0);
            self.score();
            self.buffer.truncate(real);
        }
        self.cut(true)
    }

    /// Évalue les trames entières pas encore évaluées.
    fn score(&mut self) {
        let from = self.probs.len() * self.frame;
        let to = self.buffer.len() / self.frame * self.frame;
        if to <= from {
            return;
        }
        let frames = &self.buffer[from..to];
        let scored = match self.scorer.as_mut().map(|s| s.score(frames)) {
            Some(Ok(probs)) if probs.len() == frames.len() / self.frame => probs,
            Some(other) => {
                let reason = other.err().map_or_else(
                    || "nombre de trames inattendu".to_owned(),
                    |e| e.to_string(),
                );
                tracing::warn!(target: "voice::meeting", erreur = %reason, "détection de parole en échec, découpage fixe");
                self.scorer = None;
                vec![1.0; frames.len() / self.frame]
            }
            None => vec![1.0; frames.len() / self.frame],
        };
        self.probs.extend(scored);
    }

    fn cut(&mut self, finishing: bool) -> Vec<Utterance> {
        let mut out = Vec::new();
        loop {
            let scored = (self.probs.len() * self.frame).min(self.buffer.len());
            let segments = speech_segments(&self.probs, self.frame, scored);
            let Some(cut) = next_cut(&segments, scored, finishing) else {
                break;
            };
            let emitted = cut
                .audio
                .as_ref()
                .and_then(|audio| self.utterance(audio, &cut.speech));
            // Trames entières seulement, pour que les probabilités restent alignées sur l'audio.
            let drop = if finishing {
                cut.drop_to.min(self.buffer.len())
            } else {
                cut.drop_to / self.frame * self.frame
            };
            let progressed = emitted.is_some() || drop > 0;
            out.extend(emitted);
            self.drop_front(drop);
            if !progressed {
                break;
            }
        }
        if finishing {
            self.drop_front(self.buffer.len());
        }
        out
    }

    fn utterance(&mut self, audio: &Range<usize>, speech: &[Range<usize>]) -> Option<Utterance> {
        let already =
            usize::try_from(self.emitted_until.saturating_sub(self.buffer_start)).unwrap_or(0);
        let from = audio.start.max(already);
        let to = audio.end.min(self.buffer.len());
        if to <= from {
            return None;
        }
        let at = |i: usize| ms_for_samples(self.buffer_start + i as u64);
        let utterance = Utterance {
            index: self.next_index,
            start_ms: at(from),
            end_ms: at(to),
            speech_ms: speech
                .iter()
                .map(|s| (at(s.start.max(from)), at(s.end.min(to))))
                .filter(|(a, b)| b > a)
                .collect(),
            samples: self.buffer[from..to].to_vec(),
        };
        self.next_index += 1;
        self.emitted_until = self.buffer_start + to as u64;
        Some(utterance)
    }

    fn drop_front(&mut self, count: usize) {
        let count = count.min(self.buffer.len());
        if count == 0 {
            return;
        }
        self.buffer.drain(..count);
        let frames = (count / self.frame).min(self.probs.len());
        self.probs.drain(..frames);
        if !count.is_multiple_of(self.frame) {
            // Seulement à la fin : plus rien n'est évalué après ceci.
            self.probs.clear();
        }
        self.buffer_start += count as u64;
    }
}

#[cfg(test)]
// Les valeurs de test restent petites.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
mod tests {
    use super::*;
    use crate::audio_toolkit::vad::{VadFrame, VoiceActivityDetector};

    const FRAME: usize = 512;

    /// Évalue une trame d'après son premier échantillon (les tests écrivent 1.0 pour la parole).
    struct FirstSample;

    impl VoiceActivityDetector for FirstSample {
        fn push_frame<'a>(&'a mut self, _frame: &'a [f32]) -> anyhow::Result<VadFrame<'a>> {
            unreachable!("only scored")
        }
        fn frame_samples(&self) -> usize {
            FRAME
        }
    }

    impl SpeechScorer for FirstSample {
        fn score(&mut self, frames: &[f32]) -> anyhow::Result<Vec<f32>> {
            Ok(frames.chunks(FRAME).map(|f| f[0]).collect())
        }
    }

    fn ms(ms: u64) -> usize {
        samples_for_ms(ms)
    }

    /// Audio de `total_ms` avec de la parole (1.0) sur les intervalles donnés, en ms.
    fn audio(total_ms: u64, speech: &[(u64, u64)]) -> Vec<f32> {
        let mut out = vec![0.0; ms(total_ms)];
        for &(a, b) in speech {
            out[ms(a)..ms(b)].fill(1.0);
        }
        out
    }

    fn run(samples: &[f32]) -> Vec<Utterance> {
        let mut cutter = UtteranceCutter::new(Some(Box::new(FirstSample)));
        let mut out = Vec::new();
        for piece in samples.chunks(1_600) {
            out.extend(cutter.push(piece));
        }
        out.extend(cutter.finish());
        out
    }

    fn bounds(utterances: &[Utterance]) -> Vec<(i64, i64)> {
        utterances.iter().map(|u| (u.start_ms, u.end_ms)).collect()
    }

    /// Indique si `a` est à moins d'une trame (32 ms) plus le remplissage du détecteur
    /// (30 ms) de `b`.
    fn near(a: i64, b: i64) -> bool {
        (a - b).abs() <= 70
    }

    #[test]
    fn pauses_end_utterances_with_a_margin() {
        let utterances = run(&audio(12_000, &[(1_000, 4_000), (5_000, 8_000)]));
        assert_eq!(utterances.len(), 2, "{:?}", bounds(&utterances));
        let (a, b) = (&utterances[0], &utterances[1]);
        assert!(
            near(a.start_ms, 800) && near(a.end_ms, 4_200),
            "{:?}",
            bounds(&utterances)
        );
        assert!(
            near(b.start_ms, 4_800) && near(b.end_ms, 8_200),
            "{:?}",
            bounds(&utterances)
        );
        assert!(near(a.speech_ms[0].0, 1_000) && near(b.speech_ms[0].0, 5_000));
        // L'audio et les temps concordent, et rien ne se chevauche.
        for u in &utterances {
            let expected = ms((u.end_ms - u.start_ms) as u64);
            assert!(u.samples.len().abs_diff(expected) <= 16);
        }
        assert!(a.end_ms <= b.start_ms);
        assert_eq!((a.index, b.index), (0, 1));
    }

    #[test]
    fn short_pauses_stay_inside_an_utterance() {
        let utterances = run(&audio(10_000, &[(1_000, 3_000), (3_400, 6_000)]));
        assert_eq!(utterances.len(), 1);
        assert_eq!(utterances[0].speech_ms.len(), 2);
        assert!(near(utterances[0].end_ms, 6_200));
    }

    #[test]
    fn silence_alone_is_never_transcribed() {
        assert_eq!(run(&audio(30_000, &[])).len(), 0);
        let mut cutter = UtteranceCutter::new(Some(Box::new(FirstSample)));
        cutter.push(&audio(30_000, &[]));
        // Seule la queue inactive est gardée (plus l'arrondi aux trames entières et
        // la trame pas encore évaluée).
        assert!(cutter.buffer.len() <= ms(IDLE_KEEP_MS) + 2 * FRAME);
    }

    #[test]
    fn long_speech_is_cut_at_its_longest_pause() {
        // 25 s de parole avec des pauses de 200 ms à 6 s et de 400 ms à 12 s.
        let utterances = run(&audio(
            28_000,
            &[(1_000, 6_000), (6_200, 12_000), (12_400, 26_000)],
        ));
        assert_eq!(utterances.len(), 2, "{:?}", bounds(&utterances));
        assert!(
            near(utterances[0].end_ms, 12_200),
            "{:?}",
            bounds(&utterances)
        );
        assert!(utterances[0].end_ms - utterances[0].start_ms <= 20_000);
        assert!(near(utterances[1].start_ms, 12_200));
        assert!(utterances[0].end_ms <= utterances[1].start_ms);
    }

    #[test]
    fn speech_without_pause_is_cut_at_twenty_seconds() {
        let utterances = run(&audio(45_000, &[(0, 45_000)]));
        assert_eq!(utterances.len(), 3, "{:?}", bounds(&utterances));
        assert!(near(utterances[0].end_ms, 20_000));
        assert!(near(utterances[1].start_ms, utterances[0].end_ms));
        let total: usize = utterances.iter().map(|u| u.samples.len()).sum();
        // Rien de perdu, rien de doublé (à une trame près).
        assert!(total.abs_diff(ms(45_000)) <= FRAME);
    }

    #[test]
    fn a_short_utterance_goes_with_the_next() {
        // « Oui. » (0,8 s), une pause de 1 s, puis une vraie phrase.
        let utterances = run(&audio(10_000, &[(1_000, 1_800), (2_800, 6_000)]));
        assert_eq!(utterances.len(), 1, "{:?}", bounds(&utterances));
        assert!(near(utterances[0].start_ms, 800));
        assert_eq!(utterances[0].speech_ms.len(), 2);
    }

    #[test]
    fn a_short_utterance_alone_goes_after_a_wait() {
        let utterances = run(&audio(10_000, &[(1_000, 1_800)]));
        assert_eq!(utterances.len(), 1);
        assert!(near(utterances[0].end_ms, 2_000));
    }

    #[test]
    fn speech_running_at_the_end_is_kept() {
        let utterances = run(&audio(5_000, &[(2_000, 5_000)]));
        assert_eq!(utterances.len(), 1);
        assert_eq!(utterances[0].end_ms, 5_000);
    }

    #[test]
    fn without_a_detector_the_meeting_is_cut_every_twenty_seconds() {
        let mut cutter = UtteranceCutter::new(None);
        let mut out = cutter.push(&vec![0.0; ms(50_000)]);
        out.extend(cutter.finish());
        assert_eq!(out.len(), 3);
        assert!(near(out[0].end_ms, 20_000));
    }

    #[test]
    fn plan_waits_for_the_pause() {
        let range = ms(1_000)..ms(3_000);
        let speech = std::slice::from_ref(&range);
        assert_eq!(next_cut(speech, ms(3_300), false), None);
        let cut = next_cut(speech, ms(3_700), false).unwrap();
        assert_eq!(cut.audio, Some(ms(800)..ms(3_200)));
        assert_eq!(cut.drop_to, ms(3_200));
    }
}
