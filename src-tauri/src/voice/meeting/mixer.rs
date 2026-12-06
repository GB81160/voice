//! Transformation des deux captures (micro et son du PC) en un seul flux mono
//! à 16 kHz : réduction en mono, rééchantillonnage, alignement sur l'horloge murale, mixage,
//! suivi du niveau et du silence.

use std::collections::VecDeque;

use rubato::audioadapter_buffers::direct::SequentialSlice;
use rubato::{Fft, FixedSync, Resampler, WindowFunction};

use super::SAMPLE_RATE;

/// Moyenne des trames entrelacées de `channels` canaux pour obtenir du mono.
#[must_use]
pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    #[allow(clippy::cast_precision_loss)] // un nombre de canaux est minuscule
    let scale = 1.0 / channels as f32;
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() * scale)
        .collect()
}

/// Trames d'entrée que le rééchantillonneur prend par étape.
const RESAMPLER_CHUNK: usize = 1024;

/// Pourquoi un rééchantillonneur n'a pas pu être construit ou exécuté.
#[derive(Debug, thiserror::Error)]
pub enum ResampleError {
    #[error("rééchantillonnage impossible depuis {rate} Hz : {message}")]
    Construction { rate: u32, message: String },
    #[error("rééchantillonnage en échec : {0}")]
    Process(String),
}

/// Rééchantillonneur mono en flux vers [`SAMPLE_RATE`] (le rééchantillonneur FFT de rubato,
/// comme voice-recorder l'utilise pour la dictée). Un simple passage à 16 kHz.
pub struct MonoResampler {
    inner: Option<Box<Fft<f32>>>,
    in_buf: Vec<f32>,
    out_buf: Vec<f32>,
}

impl MonoResampler {
    /// Un rééchantillonneur depuis `in_rate` Hz.
    pub fn new(in_rate: u32) -> Result<Self, ResampleError> {
        if in_rate == SAMPLE_RATE {
            return Ok(Self {
                inner: None,
                in_buf: Vec::new(),
                out_buf: Vec::new(),
            });
        }
        let resampler = Fft::<f32>::new_custom(
            in_rate as usize,
            SAMPLE_RATE as usize,
            RESAMPLER_CHUNK,
            1,
            1,
            WindowFunction::BlackmanHarris2,
            FixedSync::Input,
        )
        .map_err(|e| ResampleError::Construction {
            rate: in_rate,
            message: e.to_string(),
        })?;
        let out_len = resampler.output_frames_max();
        let in_len = resampler.input_frames_max();
        Ok(Self {
            inner: Some(Box::new(resampler)),
            in_buf: Vec::with_capacity(in_len),
            out_buf: vec![0.0; out_len],
        })
    }

    /// Rééchantillonne `samples` et ajoute le résultat à `out`. Jusqu'à un bloc
    /// d'entrée attend l'appel suivant.
    pub fn push(
        &mut self,
        mut samples: &[f32],
        out: &mut VecDeque<f32>,
    ) -> Result<(), ResampleError> {
        let Some(resampler) = self.inner.as_mut() else {
            out.extend(samples);
            return Ok(());
        };
        while !samples.is_empty() {
            // rubato peut arrondir son bloc à des blocs FFT entiers : le demander à chaque fois.
            let need = resampler.input_frames_next();
            let take = need.saturating_sub(self.in_buf.len()).min(samples.len());
            self.in_buf.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            if self.in_buf.len() < need {
                break;
            }
            let out_len = self.out_buf.len();
            let input = SequentialSlice::new(&self.in_buf, 1, need)
                .map_err(|e| ResampleError::Process(e.to_string()))?;
            let mut output = SequentialSlice::new_mut(&mut self.out_buf, 1, out_len)
                .map_err(|e| ResampleError::Process(e.to_string()))?;
            let (_, written) = resampler
                .process_into_buffer(&input, &mut output, None)
                .map_err(|e| ResampleError::Process(e.to_string()))?;
            out.extend(&self.out_buf[..written]);
            self.in_buf.clear();
        }
        Ok(())
    }
}

/// Prend `n` échantillons en tête de `queue`, en complétant avec du silence quand elle
/// en contient moins (une capture qui ne livre rien, comme le son du PC quand
/// rien ne joue, ou un périphérique perdu).
///
/// Quand la file garde ensuite plus de `max_backlog` échantillons (l'horloge du
/// périphérique va plus vite que l'horloge murale), les échantillons en trop les plus anciens
/// sont jetés pour que les deux sources restent alignées.
pub fn take_aligned(queue: &mut VecDeque<f32>, n: usize, max_backlog: usize) -> Vec<f32> {
    let available = queue.len().min(n);
    let mut out: Vec<f32> = queue.drain(..available).collect();
    out.resize(n, 0.0);
    if queue.len() > max_backlog {
        let excess = queue.len() - max_backlog / 2;
        queue.drain(..excess);
    }
    out
}

/// Combien d'échantillons mixer maintenant pour atteindre `target` depuis `produced`, et combien
/// en sauter : jamais plus de `max` d'un coup, pour qu'une horloge murale qui a sauté
/// (le PC était en veille) ne devienne pas des minutes de silence dans l'enregistrement.
#[must_use]
pub fn due(target: u64, produced: u64, max: u64) -> (u64, u64) {
    let gap = target.saturating_sub(produced);
    if gap > max {
        (max, gap - max)
    } else {
        (gap, 0)
    }
}

/// Additionne les deux sources échantillon par échantillon, écrêtées à [-1, 1]. Les deux ont la
/// même longueur (voir [`take_aligned`]).
#[must_use]
pub fn mix(mic: &[f32], system: &[f32]) -> Vec<f32> {
    mic.iter()
        .zip(system)
        .map(|(a, b)| (a + b).clamp(-1.0, 1.0))
        .collect()
}

/// Moyenne quadratique de `samples` (0 si vide).
#[must_use]
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let mean = (sum / samples.len() as f64).sqrt() as f32;
    mean
}

/// Plancher de l'indicateur de niveau, en dBFS.
const LEVEL_FLOOR_DB: f32 = -60.0;
/// Sous ce niveau, une source compte comme silencieuse (dBFS).
const SILENCE_DB: f32 = -50.0;

fn dbfs(rms: f32) -> f32 {
    if rms <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * rms.log10()
    }
}

/// Niveau affiché à l'utilisateur, 0..1 (-60 dBFS .. 0 dBFS).
#[must_use]
pub fn level(rms: f32) -> f32 {
    ((dbfs(rms) - LEVEL_FLOOR_DB) / -LEVEL_FLOOR_DB).clamp(0.0, 1.0)
}

/// Indique si un bloc avec cette valeur RMS est du silence.
#[must_use]
pub fn is_silent(rms: f32) -> bool {
    dbfs(rms) < SILENCE_DB
}

/// Durée pendant laquelle une source reste silencieuse avant que l'utilisateur soit prévenu.
pub const SILENCE_ALERT_MS: i64 = 20_000;

/// Compte depuis combien de temps une source est silencieuse et le signale une fois par silence quand
/// elle franchit [`SILENCE_ALERT_MS`].
#[derive(Debug, Default, Clone)]
pub struct SilenceTracker {
    silent_ms: i64,
    alerted: bool,
}

impl SilenceTracker {
    /// Ajoute `elapsed_ms` d'audio ; renvoie `true` quand le silence vient
    /// d'atteindre le seuil d'alerte.
    pub fn update(&mut self, silent: bool, elapsed_ms: i64) -> bool {
        if !silent {
            self.silent_ms = 0;
            self.alerted = false;
            return false;
        }
        self.silent_ms = self.silent_ms.saturating_add(elapsed_ms.max(0));
        if !self.alerted && self.silent_ms >= SILENCE_ALERT_MS {
            self.alerted = true;
            return true;
        }
        false
    }

    /// Recommence à compter (un périphérique a été rouvert), sans nouvelle alerte
    /// avant le prochain silence complet.
    pub fn reset(&mut self) {
        self.silent_ms = 0;
        self.alerted = false;
    }

    #[must_use]
    pub fn silent_ms(&self) -> i64 {
        self.silent_ms
    }
}

/// Convertit un échantillon en PCM 16 bits (pour le fichier FLAC).
#[must_use]
pub fn to_i16(sample: f32) -> i32 {
    #[allow(clippy::cast_possible_truncation)] // ramené d'abord dans la plage des i16
    let value = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i32;
    value
}

#[cfg(test)]
#[allow(clippy::float_cmp, clippy::cast_precision_loss)]
mod tests {
    use super::*;

    #[test]
    fn downmix_averages_the_channels() {
        assert_eq!(downmix(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert_eq!(downmix(&[0.3, 0.6], 1), vec![0.3, 0.6]);
        // Une trame partielle à la fin est jetée.
        assert_eq!(downmix(&[0.2, 0.4, 0.9], 2).len(), 1);
    }

    #[test]
    fn mix_sums_and_clips() {
        assert_eq!(
            mix(&[0.25, 0.9, -0.8], &[0.5, 0.5, -0.5]),
            vec![0.75, 1.0, -1.0]
        );
    }

    #[test]
    fn take_aligned_pads_a_source_that_delivers_nothing() {
        let mut queue: VecDeque<f32> = VecDeque::from(vec![0.1, 0.2]);
        assert_eq!(take_aligned(&mut queue, 4, 100), vec![0.1, 0.2, 0.0, 0.0]);
        assert_eq!(queue.len(), 0);
        assert_eq!(take_aligned(&mut queue, 3, 100), vec![0.0; 3]);
    }

    #[test]
    fn take_aligned_drops_a_backlog_that_grew_too_long() {
        let mut queue: VecDeque<f32> = (0..20).map(|i| i as f32).collect();
        let out = take_aligned(&mut queue, 4, 10);
        assert_eq!(out, vec![0.0, 1.0, 2.0, 3.0]);
        // 16 restants > 10 : réduits à la moitié de la marge, les plus récents gardés.
        assert_eq!(queue.len(), 5);
        assert_eq!(queue.front().copied(), Some(15.0));

        let mut short: VecDeque<f32> = (0..8).map(|i| i as f32).collect();
        take_aligned(&mut short, 4, 10);
        assert_eq!(short.len(), 4);
    }

    #[test]
    fn levels_follow_the_decibels() {
        assert_eq!(level(0.0), 0.0);
        assert_eq!(level(1.0), 1.0);
        assert!((level(0.031_622_8) - 0.5).abs() < 0.01); // -30 dBFS
        assert!(is_silent(0.0));
        assert!(is_silent(0.001)); // -60 dBFS
        assert!(!is_silent(0.01)); // -40 dBFS
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[0.5, -0.5]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn silence_alert_fires_once_after_twenty_seconds() {
        let mut tracker = SilenceTracker::default();
        let mut alerts = 0;
        for _ in 0..199 {
            alerts += usize::from(tracker.update(true, 100));
        }
        assert_eq!(alerts, 0);
        assert_eq!(tracker.silent_ms(), 19_900);
        assert!(tracker.update(true, 100));
        // Toujours silencieux : pas de seconde alerte.
        for _ in 0..300 {
            assert!(!tracker.update(true, 100));
        }
        // Le son revient, puis un nouveau silence déclenche de nouveau une alerte.
        assert!(!tracker.update(false, 100));
        assert_eq!(tracker.silent_ms(), 0);
        let alerts: usize = (0..200)
            .map(|_| usize::from(tracker.update(true, 100)))
            .sum();
        assert_eq!(alerts, 1);
        tracker.reset();
        assert_eq!(tracker.silent_ms(), 0);
    }

    #[test]
    fn pcm_conversion_clamps() {
        assert_eq!(to_i16(0.0), 0);
        assert_eq!(to_i16(1.0), 32_767);
        assert_eq!(to_i16(-2.0), -32_767);
        assert_eq!(to_i16(0.5), 16_384);
    }

    #[test]
    fn resampler_converts_48_khz_to_16_khz() {
        let mut resampler = MonoResampler::new(48_000).unwrap();
        let mut out = VecDeque::new();
        // Une seconde d'un son à 440 Hz, en morceaux inégaux.
        let tone: Vec<f32> = (0..48_000)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        for piece in tone.chunks(700) {
            resampler.push(piece, &mut out).unwrap();
        }
        // Blocs entiers seulement : il peut manquer jusqu'à un bloc (et le retard du filtre).
        assert!(out.len() <= 16_000, "{} samples", out.len());
        assert!(out.len() >= 16_000 - 1_024, "{} samples", out.len());
        let tail: Vec<f32> = out.iter().skip(2_000).copied().collect();
        assert!((rms(&tail) - 0.5 / 2f32.sqrt()).abs() < 0.02);
    }

    #[test]
    fn resampler_passes_16_khz_through() {
        let mut resampler = MonoResampler::new(16_000).unwrap();
        let mut out = VecDeque::new();
        resampler.push(&[0.1, 0.2, 0.3], &mut out).unwrap();
        assert_eq!(out, VecDeque::from(vec![0.1, 0.2, 0.3]));
    }

    #[test]
    fn catching_up_is_bounded() {
        // Un tic normal : tout est mixé.
        assert_eq!(due(16_000, 14_400, 48_000), (1_600, 0));
        assert_eq!(due(100, 200, 48_000), (0, 0));
        // Dix minutes en veille : 3 s sont mixées, le reste est sauté.
        let asleep = 16_000 * 600;
        assert_eq!(due(asleep, 0, 48_000), (48_000, asleep - 48_000));
        // Le tic suivant, avec le saut compté, est de nouveau normal.
        assert_eq!(
            due(asleep + 1_600 - (asleep - 48_000), 48_000, 48_000),
            (1_600, 0)
        );
    }
}
