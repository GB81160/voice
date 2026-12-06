use rustfft::{num_complex::Complex32, Fft, FftPlanner};
use std::sync::Arc;

// `db` ci-dessous n'est pas un vrai dBFS : c'est une moyenne par bin divisée par
// la taille de la fenêtre FFT, qui tombe environ 20 dB trop bas pour la parole.
// Cette fenêtre est donc calibrée sur de l'audio de micro mesuré (dictée vers
// -32 dBFS, bruit de fond de la pièce vers -48 dBFS) plutôt que sur des dBFS
// absolus. L'ancien -55/-8 laissait la parole à environ 1 px au-dessus du plancher
// de la barre, ce qui donne l'impression d'une onde figée (#1694). Pas plus bas
// que -68 : à -70, une pièce bruyante fait frémir l'onde au repos.
const DB_MIN: f32 = -68.0;
const DB_MAX: f32 = -30.0;
const GAIN: f32 = 1.3;
const CURVE_POWER: f32 = 0.7;

// Voice : un micro éloigné ou faible garde la parole sous DB_MIN (mesuré : une voix
// à -51 dBFS en moyenne sur un micro USB fifine), donc la barre restait plate
// alors que la dictée fonctionnait. La bande vocale est donc aussi lue par rapport
// au plancher de bruit propre à la pièce, sur tous les buckets à la fois (un seul
// bin FFT saute de plusieurs dB sur le bruit de fond) : à RELATIVE_MARGIN_DB
// au-dessus du plancher, la barre commence à bouger ; RELATIVE_SPAN_DB plus haut,
// elle est pleine. La marge garde le bruit de fond immobile.
const RELATIVE_MARGIN_DB: f32 = 6.0;
const RELATIVE_SPAN_DB: f32 = 24.0;
// Puissance de la bande moyennée sur quelques trames (environ 80 ms), assez court pour les syllabes.
const POWER_SMOOTHING: f32 = 0.35;
// Le plancher suit vite une pièce plus calme, régulièrement une pièce plus
// bruyante proche du plancher, et à peine tout ce qui le dépasse (la parole) :
// il ne reste donc jamais bloqué.
const FLOOR_FALL: f32 = 0.15;
const FLOOR_RISE: f32 = 0.05;
const FLOOR_CREEP: f32 = 0.0005;

pub struct AudioVisualiser {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    bucket_ranges: Vec<(usize, usize)>,
    fft_input: Vec<Complex32>,
    band_floor_db: Option<f32>,
    band_power: Option<f32>,
    buffer: Vec<f32>,
    window_size: usize,
    buckets: usize,
}

impl AudioVisualiser {
    pub fn new(
        sample_rate: u32,
        window_size: usize,
        buckets: usize,
        freq_min: f32,
        freq_max: f32,
    ) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(window_size);

        // Précalcule la fenêtre de Hann
        let window: Vec<f32> = (0..window_size)
            .map(|i| {
                0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / window_size as f32).cos())
            })
            .collect();

        // Précalcule les plages de fréquences des buckets
        let nyquist = sample_rate as f32 / 2.0;
        let freq_min = freq_min.min(nyquist);
        let freq_max = freq_max.min(nyquist);

        let mut bucket_ranges = Vec::with_capacity(buckets);

        for b in 0..buckets {
            // Espacement logarithmique pour une meilleure représentation perceptive
            let log_start = (b as f32 / buckets as f32).powi(2);
            let log_end = ((b + 1) as f32 / buckets as f32).powi(2);

            let start_hz = freq_min + (freq_max - freq_min) * log_start;
            let end_hz = freq_min + (freq_max - freq_min) * log_end;

            let start_bin = ((start_hz * window_size as f32) / sample_rate as f32) as usize;
            let mut end_bin = ((end_hz * window_size as f32) / sample_rate as f32) as usize;

            // Garantit au moins un bin par bucket
            if end_bin <= start_bin {
                end_bin = start_bin + 1;
            }

            // Borne à la plage valide
            let start_bin = start_bin.min(window_size / 2);
            let end_bin = end_bin.min(window_size / 2);

            bucket_ranges.push((start_bin, end_bin));
        }

        Self {
            fft,
            window,
            bucket_ranges,
            fft_input: vec![Complex32::new(0.0, 0.0); window_size],
            band_floor_db: None,
            band_power: None,
            buffer: Vec::with_capacity(window_size * 2),
            window_size,
            buckets,
        }
    }

    pub fn feed(&mut self, samples: &[f32]) -> Option<Vec<f32>> {
        // Ajoute les nouveaux échantillons au tampon
        self.buffer.extend_from_slice(samples);

        // Ne traite que si on a assez d'échantillons
        if self.buffer.len() < self.window_size {
            return None;
        }

        // Prend la fenêtre d'échantillons nécessaire
        let window_samples = &self.buffer[..self.window_size];

        // Retire la composante continue
        let mean = window_samples.iter().sum::<f32>() / self.window_size as f32;

        // Applique la fonction de fenêtrage et prépare l'entrée de la FFT
        for (i, &sample) in window_samples.iter().enumerate() {
            let windowed_sample = (sample - mean) * self.window[i];
            self.fft_input[i] = Complex32::new(windowed_sample, 0.0);
        }

        // Calcule la FFT
        self.fft.process(&mut self.fft_input);

        // Calcule le spectre de puissance et les niveaux des buckets
        let mut buckets = vec![0.0; self.buckets];
        let mut powers = vec![0.0_f32; self.buckets];

        for (bucket_idx, &(start_bin, end_bin)) in self.bucket_ranges.iter().enumerate() {
            if start_bin >= end_bin || end_bin > self.fft_input.len() / 2 {
                continue;
            }

            // Calcule la puissance moyenne dans cette plage de fréquences
            let mut power_sum = 0.0;
            for bin in &self.fft_input[start_bin..end_bin] {
                let magnitude = bin.norm();
                power_sum += magnitude * magnitude;
            }

            let avg_power = power_sum / (end_bin - start_bin) as f32;
            powers[bucket_idx] = avg_power;

            // Convertit en dB avec la bonne mise à l'échelle
            let db = if avg_power > 1e-12 {
                20.0 * (avg_power.sqrt() / self.window_size as f32).log10()
            } else {
                -80.0 // Plancher très bas pour une puissance nulle
            };

            // Ramène la plage de dB configurable à 0-1 (mise en forme une fois le niveau relatif connu)
            buckets[bucket_idx] = ((db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0);
        }

        // Hauteur de la bande vocale au-dessus du plancher de la pièce, répartie entre
        // les buckets selon leur part de l'énergie, puis gain et mise en forme de la courbe
        let relative = self.relative_level(&powers);
        let loudest = powers.iter().copied().fold(0.0_f32, f32::max);
        for (level, &power) in buckets.iter_mut().zip(&powers) {
            let shape = if loudest > 0.0 {
                (power / loudest).powf(0.25)
            } else {
                0.0
            };
            let normalized = level.max(relative * shape);
            *level = (normalized * GAIN).powf(CURVE_POWER).clamp(0.0, 1.0);
        }

        // Applique un léger lissage pour réduire les tremblements
        for i in 1..buckets.len() - 1 {
            buckets[i] = buckets[i] * 0.7 + buckets[i - 1] * 0.15 + buckets[i + 1] * 0.15;
        }

        // Retire du tampon les échantillons traités
        self.buffer.clear();

        Some(buckets)
    }

    /// Hauteur 0-1 de toute la bande vocale au-dessus du plancher de bruit de la
    /// pièce, que cette trame met aussi à jour.
    fn relative_level(&mut self, powers: &[f32]) -> f32 {
        let frame = powers.iter().sum::<f32>() / powers.len().max(1) as f32;
        let power = match self.band_power {
            Some(previous) => previous + POWER_SMOOTHING * (frame - previous),
            None => frame,
        };
        self.band_power = Some(power);
        let db = if power > 1e-12 {
            10.0 * power.log10()
        } else {
            -120.0
        };
        let floor = match self.band_floor_db {
            None => db,
            Some(floor) if db < floor => floor + FLOOR_FALL * (db - floor),
            Some(floor) if db < floor + RELATIVE_MARGIN_DB => floor + FLOOR_RISE * (db - floor),
            Some(floor) => floor + FLOOR_CREEP * (db - floor),
        };
        self.band_floor_db = Some(floor);
        ((db - floor - RELATIVE_MARGIN_DB) / RELATIVE_SPAN_DB).clamp(0.0, 1.0)
    }

    pub fn reset(&mut self) {
        self.buffer.clear();
        // Le prochain enregistrement mesure sa propre pièce
        self.band_floor_db = None;
        self.band_power = None;
    }
}

#[cfg(test)]
mod tests {
    use super::AudioVisualiser;

    const RATE: u32 = 16_000;
    const WINDOW: usize = 512;

    fn noise(amplitude: f32, seed: &mut u32) -> Vec<f32> {
        (0..WINDOW)
            .map(|_| {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                amplitude * ((*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5)
            })
            .collect()
    }

    fn voice(amplitude: f32, seed: &mut u32) -> Vec<f32> {
        noise(amplitude / 10.0, seed)
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let t = i as f32 / RATE as f32;
                n + amplitude
                    * [500.0, 900.0, 1700.0]
                        .iter()
                        .map(|hz| (2.0 * std::f32::consts::PI * hz * t).sin() / 3.0)
                        .sum::<f32>()
            })
            .collect()
    }

    fn peak(levels: &[f32]) -> f32 {
        levels.iter().copied().fold(0.0, f32::max)
    }

    #[test]
    fn a_quiet_voice_still_moves_the_bar_and_room_tone_does_not() {
        let mut v = AudioVisualiser::new(RATE, WINDOW, 16, 400.0, 4000.0);
        let mut seed = 7;
        // Bruit de fond d'un micro USB faible, environ -70 dBFS, pendant six secondes.
        let mut room: f32 = 0.0;
        for _ in 0..200 {
            room = room.max(peak(&v.feed(&noise(0.001, &mut seed)).unwrap_or_default()));
        }
        assert!(room < 0.1, "room tone moved the bar: {room}");
        // Une voix éloignée, environ -50 dBFS : sous la fenêtre absolue.
        let mut far = 0.0;
        for _ in 0..3 {
            far = peak(&v.feed(&voice(0.01, &mut seed)).unwrap_or_default());
        }
        assert!(far > 0.4, "a quiet voice left the bar flat: {far}");
    }

    #[test]
    fn long_speech_does_not_wear_the_bar_down() {
        let mut v = AudioVisualiser::new(RATE, WINDOW, 16, 400.0, 4000.0);
        let mut seed = 11;
        for _ in 0..30 {
            v.feed(&noise(0.001, &mut seed));
        }
        // Dix secondes de parole éloignée continue.
        let mut last = 0.0;
        for _ in 0..310 {
            last = peak(&v.feed(&voice(0.01, &mut seed)).unwrap_or_default());
        }
        assert!(last > 0.4, "{last}");
    }

    #[test]
    fn a_close_voice_fills_the_bar_from_the_first_frame() {
        let mut v = AudioVisualiser::new(RATE, WINDOW, 16, 400.0, 4000.0);
        let mut seed = 3;
        let level = peak(&v.feed(&voice(0.3, &mut seed)).unwrap_or_default());
        assert!(level > 0.6, "{level}");
    }
}
