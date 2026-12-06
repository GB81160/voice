//! Découpage des longs audios : un audio long est décodé en morceaux coupés aux
//! pauses, car la précision de la plupart des modèles se dégrade au-delà de
//! 30-40 s d'audio en un seul passage.
//!
//! Les coupes viennent des probabilités d'activité vocale par trame. Toutes les
//! durées ici sont en échantillons d'audio 16 kHz, jamais en trames, pour que la
//! taille de trame de n'importe quel détecteur fonctionne avec les mêmes règles.
//! Les seuils sont ceux de Silero.
//!
//! Porté depuis `chunking.ts` de pi-voice. Le plan de coupe est le même ; la
//! version Rust renvoie les morceaux à l'appelant pour qu'il les décode, au lieu
//! de les décoder elle-même.

use std::ops::Range;

use anyhow::Result;
use log::{debug, warn};
use once_cell::sync::Lazy;
use regex::Regex;

use super::constants;
use super::vad::SpeechScorer;

const RATE: usize = constants::WHISPER_SAMPLE_RATE as usize;

const TARGET_SECONDS: f64 = 30.0;
/// L'audio jusqu'à ce nombre d'échantillons est décodé d'un seul tenant ; au-delà, il est coupé.
const MAX_CHUNK_SAMPLES: usize = 40 * RATE;
const MIN_CHUNK_SAMPLES: usize = 5 * RATE;
/// En direct, une coupe n'est définitive qu'une fois que cette quantité d'audio
/// au-delà de sa fenêtre est évaluée : aucune coupe qu'elle autorise ne peut alors
/// laisser un reste trop court, et les coupes en direct suivent le plan du clip entier.
const LOOKAHEAD_SAMPLES: usize = MIN_CHUNK_SAMPLES;

// Valeurs par défaut de `get_speech_timestamps` de Silero, telles que `VadSession::run` les applique.
const THRESHOLD: f32 = 0.5;
const NEG_THRESHOLD: f32 = THRESHOLD - 0.15;
const MIN_SPEECH_SAMPLES: usize = 250 * RATE / 1000;
const MIN_SILENCE_SAMPLES: usize = 100 * RATE / 1000;
const SPEECH_PAD_SAMPLES: usize = 30 * RATE / 1000;

/// Segments de parole, en échantillons, à partir des probabilités de parole par
/// trame : le `get_speech_timestamps` de Silero sans durée maximale de parole.
/// `samples` est la longueur de l'audio évalué par les probabilités. Les réunions
/// de Voice coupent leurs prises de parole sur les mêmes segments
/// (`voice::meeting::blocks`).
pub(crate) fn speech_segments(
    probs: &[f32],
    frame_samples: usize,
    samples: usize,
) -> Vec<Range<usize>> {
    let mut segments: Vec<Range<usize>> = Vec::new();
    let mut triggered = false;
    let mut start = 0;
    let mut temp_end: Option<usize> = None;
    for (i, &prob) in probs.iter().enumerate() {
        let at = i * frame_samples;
        if prob >= THRESHOLD {
            temp_end = None;
            if !triggered {
                triggered = true;
                start = at;
            }
            continue;
        }
        if prob < NEG_THRESHOLD && triggered {
            let end = *temp_end.get_or_insert(at);
            if at - end < MIN_SILENCE_SAMPLES {
                continue;
            }
            if end - start > MIN_SPEECH_SAMPLES {
                segments.push(start..end);
            }
            triggered = false;
            temp_end = None;
        }
    }
    if triggered && samples.saturating_sub(start) > MIN_SPEECH_SAMPLES {
        segments.push(start..samples);
    }

    for i in 0..segments.len() {
        if i == 0 {
            segments[0].start = segments[0].start.saturating_sub(SPEECH_PAD_SAMPLES);
        }
        if i + 1 == segments.len() {
            segments[i].end = (segments[i].end + SPEECH_PAD_SAMPLES).min(samples);
            continue;
        }
        let silence = segments[i + 1].start - segments[i].end;
        let pad = if silence < 2 * SPEECH_PAD_SAMPLES {
            silence / 2
        } else {
            SPEECH_PAD_SAMPLES
        };
        segments[i].end = (segments[i].end + pad).min(samples);
        segments[i + 1].start = segments[i + 1].start.saturating_sub(pad);
    }
    segments
}

/// Un endroit où un morceau peut se terminer : le milieu d'une pause.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CutCandidate {
    cut: usize,
    gap_seconds: f64,
}

/// Un candidat au milieu de chaque pause, amorce et traîne comprises.
fn cut_candidates(segments: &[Range<usize>], samples: usize) -> Vec<CutCandidate> {
    let mut candidates = Vec::new();
    let mut silence_start = 0;
    for segment in segments
        .iter()
        .cloned()
        .chain(std::iter::once(samples..samples))
    {
        if segment.start > silence_start {
            candidates.push(CutCandidate {
                cut: (silence_start + segment.start) / 2,
                gap_seconds: (segment.start - silence_start) as f64 / RATE as f64,
            });
        }
        silence_start = silence_start.max(segment.end);
    }
    candidates
}

/// Glouton, de gauche à droite depuis `from` : chaque coupe est la pause la mieux
/// notée entre 5 et 40 s après la précédente, en préférant les pauses longues
/// proches de 30 s et celles qui laissent au moins 5 s après elles. Sans pause,
/// c'est une coupe franche à 40 s, ou à mi-chemin si elle laissait moins de 5 s.
/// Un audio de 40 s ou moins n'est jamais coupé. `candidates` doit être trié.
fn plan_cuts(candidates: &[CutCandidate], samples: usize, from: usize) -> Vec<usize> {
    let mut cuts = Vec::new();
    let mut start = from;
    // Chaque fenêtre commence après la précédente, donc les candidats antérieurs ne reviennent jamais.
    let mut first = 0;
    while samples - start > MAX_CHUNK_SAMPLES {
        while first < candidates.len() && candidates[first].cut < start + MIN_CHUNK_SAMPLES {
            first += 1;
        }
        // Une pause qui laisse moins de 5 s ne sert que si aucune autre ne convient.
        let mut best: Option<(usize, f64)> = None;
        let mut fallback: Option<(usize, f64)> = None;
        for candidate in candidates[first..]
            .iter()
            .take_while(|candidate| candidate.cut <= start + MAX_CHUNK_SAMPLES)
        {
            let position = (candidate.cut - start) as f64 / RATE as f64;
            let off_target = if position > TARGET_SECONDS {
                0.1 * (position - TARGET_SECONDS)
            } else {
                0.05 * (TARGET_SECONDS - position)
            };
            let score = candidate.gap_seconds.min(1.0) - off_target;
            if samples - candidate.cut >= MIN_CHUNK_SAMPLES
                && best.is_none_or(|(_, best)| score > best)
            {
                best = Some((candidate.cut, score));
            }
            if fallback.is_none_or(|(_, fallback)| score > fallback) {
                fallback = Some((candidate.cut, score));
            }
        }
        let hard_cut = if samples - start < MAX_CHUNK_SAMPLES + MIN_CHUNK_SAMPLES {
            start + (samples - start) / 2
        } else {
            start + MAX_CHUNK_SAMPLES
        };
        start = best.or(fallback).map_or(hard_cut, |(cut, _)| cut);
        cuts.push(start);
    }
    cuts
}

/// Crée un évaluateur neuf pour un clip.
pub type MakeScorer = Box<dyn Fn() -> Result<Box<dyn SpeechScorer>> + Send>;

/// Coupe l'audio en morceaux aux pauses au fil de son arrivée, et rend chaque
/// morceau dès que sa coupe est certaine, pour qu'il puisse être décodé pendant
/// que l'utilisateur parle encore. Envoyé d'un coup, un clip est coupé exactement
/// comme en direct : mêmes scores, même plan.
///
/// Si l'audio ne peut pas être évalué (la VAD n'arrive pas à se charger ou à
/// tourner), plus rien n'est coupé et le reste forme un seul morceau : le découpage
/// ne fait que placer les coupes, donc l'audio est quand même décodé, comme il le
/// serait sans découpage.
pub struct Chunker {
    make_scorer: MakeScorer,
    /// Créé la première fois que l'audio doit être évalué, pour qu'un clip assez
    /// court pour tenir en un morceau ne charge jamais de VAD.
    scorer: Option<Box<dyn SpeechScorer>>,
    /// La taille de trame de l'évaluateur, une fois celui-ci créé.
    frame_samples: usize,
    /// Activé quand l'évaluation échoue : plus aucune coupe.
    uncut: bool,
    /// L'audio à partir de `start` ; tout ce qui précède est déjà dans un morceau.
    pending: Vec<f32>,
    /// Une probabilité de parole par trame entière depuis le début. L'audio n'est
    /// évalué qu'une fois qu'une coupe doit être planifiée, donc un clip assez court
    /// pour tenir en un morceau n'est jamais évalué.
    probs: Vec<f32>,
    start: usize,
    len: usize,
}

impl Chunker {
    /// `make_scorer` doit créer un évaluateur neuf : les scores dépendent de ce
    /// qu'il a vu auparavant.
    pub fn new(make_scorer: MakeScorer) -> Self {
        Self {
            make_scorer,
            scorer: None,
            frame_samples: 0,
            uncut: false,
            pending: Vec::new(),
            probs: Vec::new(),
            start: 0,
            len: 0,
        }
    }

    /// Échantillons envoyés jusqu'ici, découpés ou non. Un appelant les compare à
    /// l'enregistrement complet avant de se fier aux morceaux.
    pub fn samples(&self) -> usize {
        self.len
    }

    /// Ajoute de l'audio. Renvoie, dans l'ordre, les morceaux dont cet ajout a rendu
    /// les coupes certaines. Un clip entier envoyé d'un coup est déplacé, pas copié.
    pub fn push(&mut self, pcm: impl Into<Vec<f32>>) -> Vec<Vec<f32>> {
        let pcm = pcm.into();
        self.len += pcm.len();
        if self.pending.is_empty() {
            self.pending = pcm;
        } else {
            self.pending.extend_from_slice(&pcm);
        }
        if self.uncut || self.len - self.start <= MAX_CHUNK_SAMPLES + LOOKAHEAD_SAMPLES {
            return Vec::new();
        }
        // Planifie uniquement sur des trames entières ; une trame partielle attend la suite.
        let scored = match self.score(false) {
            Ok(scored) => scored,
            Err(e) => {
                self.stop_cutting(e);
                return Vec::new();
            }
        };
        let segments = speech_segments(&self.probs, self.frame_samples, scored);
        // Une pause encore ouverte à la fin déplace son milieu en s'allongeant :
        // on attend la parole.
        if segments.last().map(|segment| segment.end) != Some(scored) {
            return Vec::new();
        }
        // Un seul plan, validé tant que toute la fenêtre de chaque coupe plus
        // l'anticipation est évaluée.
        let cuts = plan_cuts(&cut_candidates(&segments, scored), scored, self.start);
        let mut chunks = Vec::new();
        for cut in cuts {
            if scored - self.start <= MAX_CHUNK_SAMPLES + LOOKAHEAD_SAMPLES {
                break;
            }
            chunks.push(self.take_until(cut));
        }
        chunks
    }

    /// Coupe ce qui reste et renvoie les morceaux restants, dans l'ordre. Plus rien
    /// n'est envoyé ensuite.
    pub fn finish(&mut self) -> Vec<Vec<f32>> {
        let mut chunks = Vec::new();
        if !self.uncut && self.len - self.start > MAX_CHUNK_SAMPLES {
            match self.score(true) {
                Ok(_) => {
                    let segments = speech_segments(&self.probs, self.frame_samples, self.len);
                    let cuts =
                        plan_cuts(&cut_candidates(&segments, self.len), self.len, self.start);
                    for cut in cuts {
                        chunks.push(self.take_until(cut));
                    }
                }
                Err(e) => self.stop_cutting(e),
            }
        }
        if self.len > self.start {
            chunks.push(self.take_until(self.len));
        }
        chunks
    }

    /// Évalue chaque trame pas encore évaluée, en créant d'abord l'évaluateur si
    /// c'est la première fois : trames entières uniquement, ou avec `pad_last` la
    /// dernière trame partielle aussi, complétée par des zéros. Renvoie le nombre
    /// d'échantillons évalués.
    fn score(&mut self, pad_last: bool) -> Result<usize> {
        if self.scorer.is_none() {
            // Rien n'est coupé avant le premier score, donc un évaluateur neuf commence
            // au premier échantillon, comme il se doit.
            debug_assert!(self.start == 0 && self.probs.is_empty());
            let scorer = (self.make_scorer)()?;
            self.frame_samples = scorer.frame_samples();
            assert!(self.frame_samples > 0, "VAD frame size must be non-zero");
            self.scorer = Some(scorer);
        }
        let scorer = self.scorer.as_mut().expect("the scorer was made above");
        let frame = self.frame_samples;
        let scored = self.probs.len() * frame;
        // Les coupes ne tombent que dans l'audio évalué, donc son reste non évalué est en attente.
        let from = scored - self.start;
        let whole = (self.len - scored) / frame * frame;
        if whole > 0 {
            self.probs
                .extend(scorer.score(&self.pending[from..from + whole])?);
        }
        if pad_last && self.len > scored + whole {
            let mut tail = self.pending[from + whole..].to_vec();
            tail.resize(frame, 0.0);
            self.probs.extend(scorer.score(&tail)?);
            return Ok(self.len);
        }
        Ok(scored + whole)
    }

    /// L'évaluation a échoué : plus rien n'est coupé, donc le reste forme un seul morceau.
    fn stop_cutting(&mut self, e: anyhow::Error) {
        warn!(
            "Voice activity detection failed at {:.1}s; decoding the rest in one piece: {:#}",
            seconds(self.len),
            e
        );
        self.uncut = true;
    }

    fn take_until(&mut self, cut: usize) -> Vec<f32> {
        debug!(
            "Long-form chunk: {:.1}-{:.1}s",
            seconds(self.start),
            seconds(cut)
        );
        let chunk = self.pending.drain(..cut - self.start).collect();
        self.start = cut;
        chunk
    }
}

/// Écritures sans espaces entre les mots, et ponctuation CJK.
static UNSPACED: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"[\p{Han}\p{Hiragana}\p{Katakana}\p{Bopomofo}\p{Thai}\p{Lao}\p{Khmer}\p{Myanmar}\x{3000}-\x{303f}\x{ff00}-\x{ffef}]",
    )
    .unwrap()
});

fn is_unspaced(c: char) -> bool {
    UNSPACED.is_match(c.encode_utf8(&mut [0; 4]))
}

/// Textes des morceaux dans l'ordre : une espace entre deux morceaux, sauf si
/// l'un des deux côtés est une écriture sans espaces.
pub fn join_transcripts<S: AsRef<str>>(texts: &[S]) -> String {
    let mut joined = String::new();
    let mut last: Option<char> = None;
    for text in texts {
        let text = text.as_ref().trim();
        let Some(first) = text.chars().next() else {
            continue;
        };
        if last.is_some_and(|last| !is_unspaced(last) && !is_unspaced(first)) {
            joined.push(' ');
        }
        joined.push_str(text);
        last = text.chars().last();
    }
    joined
}

fn seconds(samples: usize) -> f64 {
    samples as f64 / RATE as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_toolkit::vad::{VadFrame, VoiceActivityDetector};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const FRAME: usize = 512;

    fn s(seconds: f64) -> usize {
        (seconds * RATE as f64).round() as usize
    }

    /// Probabilités par trame : parole partout sauf pendant les pauses données, en secondes.
    fn probs_with_pauses(seconds: f64, pauses: &[(f64, f64)]) -> Vec<f32> {
        (0..s(seconds) / FRAME)
            .map(|i| {
                let at = (i * FRAME) as f64 / RATE as f64;
                if pauses.iter().any(|&(start, end)| at >= start && at < end) {
                    0.0
                } else {
                    1.0
                }
            })
            .collect()
    }

    /// Positions des coupes, en dixièmes de seconde.
    fn plan(seconds: f64, pauses: &[(f64, f64)]) -> Vec<f64> {
        let samples = s(seconds);
        let segments = speech_segments(&probs_with_pauses(seconds, pauses), FRAME, samples);
        plan_cuts(&cut_candidates(&segments, samples), samples, 0)
            .into_iter()
            .map(|cut| (cut as f64 / RATE as f64 * 10.0).round() / 10.0)
            .collect()
    }

    fn lengths(chunks: &[Vec<f32>]) -> Vec<usize> {
        chunks.iter().map(Vec::len).collect()
    }

    /// Fins des morceaux, sauf le dernier, en dixièmes de seconde.
    fn cuts(chunks: &[Vec<f32>]) -> Vec<f64> {
        let mut end = 0;
        chunks[..chunks.len().saturating_sub(1)]
            .iter()
            .map(|chunk| {
                end += chunk.len();
                (end as f64 / RATE as f64 * 10.0).round() / 10.0
            })
            .collect()
    }

    #[test]
    fn cuts_prefer_long_pauses_near_30s() {
        assert!(
            plan(40.0, &[(20.0, 21.0)]).is_empty(),
            "40 s or less is never cut"
        );
        // Une pause de 1 s à 28-29 s l'emporte sur une courte pile à 30 s ; il reste
        // 41,5 s, donc on coupe encore.
        assert_eq!(
            plan(70.0, &[(28.0, 29.0), (30.0, 30.2), (55.0, 56.0)]),
            vec![28.5, 55.5]
        );
        // Sans aucune pause, les coupes sont franches, à 40 s.
        assert_eq!(plan(100.0, &[]), vec![40.0, 80.0]);
        // Une pause à moins de 5 s du début n'est jamais utilisée.
        assert_eq!(plan(60.0, &[(2.0, 3.0)]), vec![40.0]);
    }

    #[test]
    fn cuts_avoid_leaving_a_short_last_chunk() {
        // La pause à 38 s laisserait 4 s, donc la plus faible, à 10 s, l'emporte.
        assert_eq!(plan(42.0, &[(9.8, 10.2), (37.5, 38.5)]), vec![10.0]);
        // Sans pause, un reste court est partagé à parts égales au lieu d'être coupé à 40 s.
        assert_eq!(plan(84.0, &[]), vec![40.0, 62.0]);
        // Une pause qui laisse un reste court vaut quand même mieux qu'une coupe en pleine parole.
        assert_eq!(plan(40.5, &[(38.8, 39.2)]), vec![39.0]);
    }

    #[test]
    fn joins_put_spaces_only_between_spaced_scripts() {
        assert_eq!(
            join_transcripts(&[" Hello there. ", "", "General Kenobi."]),
            "Hello there. General Kenobi."
        );
        assert_eq!(
            join_transcripts(&["今天天气很好。", "我们去公园吧。"]),
            "今天天气很好。我们去公园吧。"
        );
        assert_eq!(join_transcripts(&["I said", "你好"]), "I said你好");
        assert_eq!(
            join_transcripts(&["안녕하세요.", "반갑습니다."]),
            "안녕하세요. 반갑습니다."
        );
        // CJK Extension B, hors du plan multilingue de base.
        assert_eq!(join_transcripts(&["你好𠀀", "我们"]), "你好𠀀我们");
    }

    /// Évalue chaque trame avec son premier échantillon, pour qu'un clip de test porte
    /// ses propres probabilités. Compte les trames évaluées, et échoue au
    /// `fail_on`-ième appel (à partir de 0).
    struct ScriptedScorer {
        scored: Arc<AtomicUsize>,
        calls: usize,
        fail_on: Option<usize>,
    }

    impl VoiceActivityDetector for ScriptedScorer {
        fn push_frame<'a>(&'a mut self, _frame: &'a [f32]) -> Result<VadFrame<'a>> {
            unreachable!("chunking only scores")
        }

        fn frame_samples(&self) -> usize {
            FRAME
        }
    }

    impl SpeechScorer for ScriptedScorer {
        fn score(&mut self, frames: &[f32]) -> Result<Vec<f32>> {
            assert!(frames.len().is_multiple_of(FRAME), "whole frames only");
            self.calls += 1;
            if self.fail_on == Some(self.calls - 1) {
                anyhow::bail!("scripted VAD failure");
            }
            self.scored
                .fetch_add(frames.len() / FRAME, Ordering::Relaxed);
            Ok(frames.chunks(FRAME).map(|frame| frame[0]).collect())
        }
    }

    /// Combien d'évaluateurs un découpeur a créés, et combien de trames ils ont évaluées.
    #[derive(Clone, Default)]
    struct Counts {
        made: Arc<AtomicUsize>,
        scored: Arc<AtomicUsize>,
    }

    fn scripted(fail_on: Option<usize>) -> (Chunker, Counts) {
        let counts = Counts::default();
        let make = {
            let counts = counts.clone();
            move || {
                counts.made.fetch_add(1, Ordering::Relaxed);
                let scorer = ScriptedScorer {
                    scored: Arc::clone(&counts.scored),
                    calls: 0,
                    fail_on,
                };
                Ok(Box::new(scorer) as Box<dyn SpeechScorer>)
            }
        };
        (Chunker::new(Box::new(make)), counts)
    }

    fn chunker() -> (Chunker, Counts) {
        scripted(None)
    }

    /// Audio dont chaque trame porte sa propre probabilité.
    fn clip(probs: &[f32]) -> Vec<f32> {
        probs.iter().flat_map(|&p| [p; FRAME]).collect()
    }

    /// 100 s d'audio, avec des pauses à 29-30 s et 58-59 s.
    fn long_clip() -> Vec<f32> {
        clip(&probs_with_pauses(100.0, &[(29.0, 30.0), (58.0, 59.0)]))
    }

    #[test]
    fn live_chunks_arrive_before_the_end_at_the_same_cuts() {
        // Une dernière trame partielle, évaluée avec bourrage.
        let mut pcm = long_clip();
        pcm.extend([1.0; 100]);
        let (mut once, _) = chunker();
        let mut offline = once.push(&pcm[..]);
        offline.extend(once.finish());
        // Les milieux des pauses, puis les 41,5 s restantes partagées à parts égales.
        assert_eq!(cuts(&offline), vec![29.5, 58.5, 79.3]);

        // Des morceaux qui coupent des trames, comme ceux de l'enregistreur.
        let (mut chunker, counts) = chunker();
        let mut live = Vec::new();
        for piece in pcm.chunks(FRAME * 3 + 7) {
            live.extend(chunker.push(piece));
        }
        // Une coupe est faite dès que plus de 45 s attendent : 2 des 4 morceaux
        // avant la fin.
        assert_eq!(live.len(), 2, "chunks are ready while audio still arrives");
        live.extend(chunker.finish());
        assert_eq!(lengths(&live), lengths(&offline));
        assert_eq!(live.concat(), pcm, "every sample once, in order");

        // Un seul évaluateur à état pour le clip, qui évalue chaque trame une fois.
        assert_eq!(counts.made.load(Ordering::Relaxed), 1);
        assert_eq!(
            counts.scored.load(Ordering::Relaxed),
            pcm.len().div_ceil(FRAME)
        );
    }

    #[test]
    fn live_cuts_wait_for_a_pause_to_end() {
        // À 45 s, la pause en cours va de 34 à 45 s, soit une coupe à 39,5 s ; le
        // milieu de la pause complète, 42 s, est hors d'atteinte, donc le plan coupe à 40 s.
        let pcm = clip(&probs_with_pauses(90.0, &[(34.0, 50.0)]));
        let planned = vec![s(40.0), s(40.0), pcm.len() - s(80.0)];

        let (mut chunker, _) = chunker();
        let mut live = Vec::new();
        for piece in pcm.chunks(16 * FRAME) {
            live.extend(chunker.push(piece));
        }
        live.extend(chunker.finish());
        assert_eq!(lengths(&live), planned);
    }

    #[test]
    fn audio_that_is_one_chunk_never_loads_a_vad() {
        let probs = probs_with_pauses(40.0, &[(20.0, 21.0)]);
        let pcm = clip(&probs);
        let (mut chunker, counts) = chunker();
        for frame in pcm.chunks(FRAME) {
            assert!(chunker.push(frame).is_empty());
        }
        assert_eq!(lengths(&chunker.finish()), vec![pcm.len()]);
        assert_eq!(counts.made.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_vad_failure_leaves_the_rest_in_one_piece() {
        // La VAD échoue à sa deuxième évaluation, après la sortie du premier morceau.
        let pcm = long_clip();
        let (mut chunker, _) = scripted(Some(1));
        let mut chunks = Vec::new();
        for frame in pcm.chunks(FRAME) {
            chunks.extend(chunker.push(frame));
        }
        assert_eq!(chunks.len(), 1);
        chunks.extend(chunker.finish());
        assert_eq!(cuts(&chunks), vec![29.5]);
        assert_eq!(chunks.concat(), pcm, "no audio lost");
    }
}
