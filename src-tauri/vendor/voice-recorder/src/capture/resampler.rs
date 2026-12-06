use rubato::audioadapter_buffers::direct::{InterleavedSlice, SequentialSlice};
use rubato::{
    Fft, FixedSync, Indexing, ResampleError, Resampler, ResamplerConstructionError, WindowFunction,
};
use std::fmt;

const RESAMPLER_CHUNK_SIZE: usize = 1024;

/// Plafond de tours à tranche de zéros pendant la vidange de la fin, dans `finish()`.
const MAX_TAIL_ROUNDS: usize = 8;

#[derive(Debug)]
pub enum ResamplerError {
    Resample(ResampleError),
    /// La vidange de la fin s'est arrêtée avant que tout l'audio réel soit sorti.
    TailIncomplete {
        expected: usize,
        emitted: usize,
    },
}

impl fmt::Display for ResamplerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resample(e) => write!(f, "resampler error: {e}"),
            Self::TailIncomplete { expected, emitted } => write!(
                f,
                "resampler tail incomplete: {emitted} of {expected} frames emerged"
            ),
        }
    }
}

impl From<ResampleError> for ResamplerError {
    fn from(e: ResampleError) -> Self {
        Self::Resample(e)
    }
}

/// Rééchantillonne de l'audio entrelacé à K canaux en tranches de taille fixe, émises sous forme
/// de `(samples, valid frames)`. Seule la dernière tranche est complétée par des zéros.
pub struct FrameResampler {
    resampler: Option<Fft<f32>>,
    channels: usize,
    chunk_in: usize,
    /// Trames d'entrée entrelacées en attente d'une tranche complète du rééchantillonneur.
    in_buf: Vec<f32>,
    /// Sortie entrelacée du rééchantillonneur, dimensionnée pour la plus grande tranche.
    out_buf: Vec<f32>,
    frames_per_chunk: usize,
    /// Trames de sortie entrelacées en attente d'une tranche complète.
    pending: Vec<f32>,
    in_hz: usize,
    out_hz: usize,
    /// Trames entrées et sorties, pour que `finish()` sache ce que contient sa ligne à retard.
    in_count: usize,
    out_count: usize,
}

impl FrameResampler {
    pub fn new(
        in_hz: usize,
        out_hz: usize,
        frames_per_chunk: usize,
        channels: usize,
    ) -> Result<Self, ResamplerConstructionError> {
        assert!(frames_per_chunk > 0, "chunk size must be non-zero");
        assert!(channels > 0, "channel count must be non-zero");

        let chunk_in = RESAMPLER_CHUNK_SIZE;

        // Un bloc FFT par tranche et la fenêtre BlackmanHarris2, comme le
        // `FftFixedIn` de rubato 0.16 avec une seule sous-tranche ; `Fft::new` choisirait
        // des blocs plus petits, ce qui changerait le retard et la fréquence de coupure anti-repliement.
        let resampler = if in_hz != out_hz {
            let r = Fft::<f32>::new_custom(
                in_hz,
                out_hz,
                chunk_in,
                1,
                channels,
                WindowFunction::BlackmanHarris2,
                FixedSync::Input,
            )?;
            debug_assert_eq!(r.input_frames_next(), chunk_in);
            Some(r)
        } else {
            None
        };
        let out_frames = resampler.as_ref().map_or(0, |r| r.output_frames_max());

        Ok(Self {
            resampler,
            channels,
            chunk_in,
            in_buf: Vec::with_capacity(chunk_in * channels),
            out_buf: vec![0.0; out_frames * channels],
            frames_per_chunk,
            pending: Vec::with_capacity(frames_per_chunk * channels),
            in_hz,
            out_hz,
            in_count: 0,
            out_count: 0,
        })
    }

    /// Retard de sortie, en trames de sortie (0 sans rééchantillonnage).
    pub fn output_delay(&self) -> usize {
        self.resampler.as_ref().map_or(0, |r| r.output_delay())
    }

    /// Reçoit des trames entières entrelacées.
    pub fn push(
        &mut self,
        mut src: &[f32],
        mut emit: impl FnMut(&[f32], usize),
    ) -> Result<(), ResamplerError> {
        debug_assert_eq!(src.len() % self.channels, 0, "partial frame");
        if self.resampler.is_none() {
            self.emit_frames(src, &mut emit);
            return Ok(());
        }
        self.in_count += src.len() / self.channels;

        let chunk_samples = self.chunk_in * self.channels;
        while !src.is_empty() {
            let take = (chunk_samples - self.in_buf.len()).min(src.len());
            self.in_buf.extend_from_slice(&src[..take]);
            src = &src[take..];

            if self.in_buf.len() == chunk_samples {
                let frames = self.process()?;
                self.out_count += frames;
                self.emit_output(frames, &mut emit);
            }
        }
        Ok(())
    }

    /// Vide la fin et la dernière tranche complétée, même si la fin échoue.
    pub fn finish(&mut self, mut emit: impl FnMut(&[f32], usize)) -> Result<(), ResamplerError> {
        let result = self.drain_tail(&mut emit);

        if !self.pending.is_empty() {
            let valid_frames = self.pending.len() / self.channels;
            self.pending
                .resize(self.frames_per_chunk * self.channels, 0.0);
            emit(&self.pending, valid_frames);
            self.pending.clear();
        }
        result
    }

    fn drain_tail(&mut self, emit: &mut impl FnMut(&[f32], usize)) -> Result<(), ResamplerError> {
        if self.resampler.is_none() || self.in_count == 0 {
            return Ok(());
        }
        // Tout l'audio réel est sorti une fois que in*ratio + delay trames le sont.
        let delay = self.output_delay();
        let expected = self.in_count * self.out_hz / self.in_hz + delay;

        // Ne garde que la sortie réelle ; le remplissage interne est synthétique.
        if !self.in_buf.is_empty() {
            let frames = self.process()?;
            let take = expected.saturating_sub(self.out_count).min(frames);
            self.out_count += take;
            self.emit_output(take, emit);
        }

        // Injecte des zéros jusqu'à ce que tout l'audio réel soit sorti.
        let mut rounds = 0;
        while self.out_count < expected && rounds < MAX_TAIL_ROUNDS {
            rounds += 1;
            let frames = self.process()?;
            let take = (expected - self.out_count).min(frames);
            self.out_count += take;
            self.emit_output(take, emit);
        }
        if self.out_count < expected {
            return Err(ResamplerError::TailIncomplete {
                expected,
                emitted: self.out_count,
            });
        }
        Ok(())
    }

    /// Efface tout l'état entre deux enregistrements, pour qu'aucun audio ne fuie dans le suivant.
    pub fn reset(&mut self) {
        self.in_buf.clear();
        self.pending.clear();
        self.in_count = 0;
        self.out_count = 0;
        if let Some(ref mut resampler) = self.resampler {
            resampler.reset();
        }
    }

    /// Rééchantillonne et vide `in_buf`, que le rééchantillonneur complète par des zéros jusqu'à
    /// une tranche entière. Renvoie les trames écrites dans `out_buf`.
    fn process(&mut self) -> Result<usize, ResampleError> {
        let resampler = self.resampler.as_mut().unwrap();
        let in_frames = self.in_buf.len() / self.channels;
        let out_frames = self.out_buf.len() / self.channels;
        let indexing = Some(Indexing::new().partial_len(in_frames));
        // Le mono est disposé de la même façon dans les deux cas ; l'adaptateur séquentiel copie
        // des slices entières, là où l'adaptateur entrelacé copie échantillon par échantillon.
        let result = if self.channels == 1 {
            let input = SequentialSlice::new(&self.in_buf, 1, in_frames).unwrap();
            let mut output = SequentialSlice::new_mut(&mut self.out_buf, 1, out_frames).unwrap();
            resampler.process_into_buffer(&input, &mut output, indexing.as_ref())
        } else {
            let input = InterleavedSlice::new(&self.in_buf, self.channels, in_frames).unwrap();
            let mut output =
                InterleavedSlice::new_mut(&mut self.out_buf, self.channels, out_frames).unwrap();
            resampler.process_into_buffer(&input, &mut output, indexing.as_ref())
        };
        self.in_buf.clear();
        Ok(result?.1)
    }

    /// Émet les `frames` premières trames de `out_buf`.
    fn emit_output(&mut self, frames: usize, emit: &mut impl FnMut(&[f32], usize)) {
        let out = std::mem::take(&mut self.out_buf);
        self.emit_frames(&out[..frames * self.channels], emit);
        self.out_buf = out;
    }

    fn emit_frames(&mut self, mut data: &[f32], emit: &mut impl FnMut(&[f32], usize)) {
        let chunk_samples = self.frames_per_chunk * self.channels;
        while !data.is_empty() {
            let space = chunk_samples - self.pending.len();
            let take = space.min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];

            if self.pending.len() == chunk_samples {
                emit(&self.pending, self.frames_per_chunk);
                self.pending.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_output(resampler: &mut FrameResampler, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        resampler
            .push(input, |frame, _| out.extend_from_slice(frame))
            .unwrap();
        out
    }

    #[test]
    fn reset_between_recordings_no_crosstalk() {
        let mut r = FrameResampler::new(48000, 16000, 480, 1).unwrap();

        let ramp: Vec<f32> = (0..48000).map(|i| i as f32 / 48000.0).collect();
        let out1 = collect_output(&mut r, &ramp);
        r.finish(|_, _| {}).unwrap();
        assert!(!out1.is_empty(), "Recording 1 should produce output");

        r.reset();

        let dc = vec![-0.5f32; 48000];
        let out2 = collect_output(&mut r, &dc);

        // Ignore le transitoire de la première tranche ; le reste ne doit plus porter trace de la rampe.
        let tail = &out2[480..];
        for (i, &s) in tail.iter().enumerate() {
            assert!(
                (s - (-0.5)).abs() < 0.05,
                "Recording 2 sample {} = {} (expected ~-0.5); ramp leaked through",
                i + 480,
                s
            );
        }
    }

    /// Pousse du silence terminé par une salve de 200 échantillons à 0.5, puis vérifie que finish()
    /// récupère la salve et émet floor(input*ratio) + output_delay échantillons,
    /// complétés jusqu'à des trames entières de 480 échantillons.
    fn assert_tail_burst_flushed(in_hz: usize, input_len: usize, expected_out: usize) {
        let mut rs = FrameResampler::new(in_hz, 16000, 480, 1).unwrap();
        let mut input = vec![0.0f32; input_len];
        input[input_len - 200..].fill(0.5);

        let mut out = Vec::new();
        rs.push(&input, |frame, _| out.extend_from_slice(frame))
            .unwrap();
        rs.finish(|frame, _| out.extend_from_slice(frame)).unwrap();

        let max_abs = out.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(
            max_abs > 0.3,
            "tail burst was lost in the resampler, max_abs={max_abs}"
        );
        assert_eq!(out.len(), expected_out);
    }

    #[test]
    fn finish_flushes_the_tail() {
        // 48 kHz, tranches exactes : in_buf reste vide, donc la salve ne survit
        // que par la vidange de la ligne à retard. 4096 en entrée -> 1365 réels + 171 de retard.
        assert_tail_burst_flushed(48000, 4 * RESAMPLER_CHUNK_SIZE, 1920);
        // 44,1 kHz : fft_size_in (1323) dépasse la tranche de 1024, donc la vidange
        // doit survivre à un tour sans sortie. 4096 en entrée -> 1486 réels + 240 de retard.
        assert_tail_burst_flushed(44100, 4 * RESAMPLER_CHUNK_SIZE, 1920);
        // Se termine au milieu d'une tranche : voie de la tranche partielle et vidange du retard ensemble.
        // 4396 en entrée -> 1465 réels + 171 de retard.
        assert_tail_burst_flushed(48000, 4 * RESAMPLER_CHUNK_SIZE + 300, 1920);
    }

    fn signal(rate: usize, channel: usize, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| {
                let t = i as f64 / rate as f64;
                ((2.0 * std::f64::consts::PI * (300.0 + 250.0 * channel as f64) * t).sin() * 0.5)
                    as f32
            })
            .collect()
    }

    /// Rééchantillonne `input` (entrelacé) en poussées irrégulières et renvoie les
    /// tranches émises sous forme de (samples, valid frames).
    fn run(
        in_hz: usize,
        out_hz: usize,
        frames_per_chunk: usize,
        channels: usize,
        input: &[f32],
    ) -> Vec<(Vec<f32>, usize)> {
        let mut r = FrameResampler::new(in_hz, out_hz, frames_per_chunk, channels).unwrap();
        let mut chunks = Vec::new();
        let mut rest = input;
        for (i, size) in [1usize, 333, 1024, 7, 2048].iter().cycle().enumerate() {
            if rest.is_empty() || i > 10_000 {
                break;
            }
            let take = (size * channels).min(rest.len());
            r.push(&rest[..take], |c, v| chunks.push((c.to_vec(), v)))
                .unwrap();
            rest = &rest[take..];
        }
        r.finish(|c, v| chunks.push((c.to_vec(), v))).unwrap();
        chunks
    }

    #[test]
    fn stereo_channels_match_mono_resampling_exactly() {
        for (in_hz, out_hz) in [
            (48_000, 16_000),
            (44_100, 16_000),
            (16_000, 48_000),
            (48_000, 48_000),
        ] {
            let frames = in_hz / 3 + 17;
            let left = signal(in_hz, 0, frames);
            let right = signal(in_hz, 1, frames);
            let stereo: Vec<f32> = left
                .iter()
                .zip(&right)
                .flat_map(|(&l, &r)| [l, r])
                .collect();

            let out = run(in_hz, out_hz, 480, 2, &stereo);
            let out_left = run(in_hz, out_hz, 480, 1, &left);
            let out_right = run(in_hz, out_hz, 480, 1, &right);

            let joined: Vec<f32> = out.iter().flat_map(|(c, _)| c.clone()).collect();
            let got_left: Vec<u32> = joined.iter().step_by(2).map(|s| s.to_bits()).collect();
            let got_right: Vec<u32> = joined
                .iter()
                .skip(1)
                .step_by(2)
                .map(|s| s.to_bits())
                .collect();
            let want = |o: &Vec<(Vec<f32>, usize)>| -> Vec<u32> {
                o.iter()
                    .flat_map(|(c, _)| c.iter().map(|s| s.to_bits()))
                    .collect()
            };
            assert_eq!(got_left, want(&out_left), "{in_hz}->{out_hz} left");
            assert_eq!(got_right, want(&out_right), "{in_hz}->{out_hz} right");
            let valid = |o: &Vec<(Vec<f32>, usize)>| o.iter().map(|(_, v)| *v).collect::<Vec<_>>();
            assert_eq!(valid(&out), valid(&out_left));
        }
    }

    #[test]
    fn output_counts_follow_the_frame_count_formula() {
        // floor(input * out / in) plus le retard de sortie ; le passage direct est exact.
        for in_hz in [8_000, 16_000, 22_050, 32_000, 44_100, 48_000, 96_000] {
            for frames in [1, 10, 1023, 1024, 4097, in_hz / 3] {
                let input = signal(in_hz, 0, frames);
                let chunks = run(in_hz, 16_000, 480, 1, &input);
                let valid: usize = chunks.iter().map(|(_, v)| *v).sum();
                let delay = FrameResampler::new(in_hz, 16_000, 480, 1)
                    .unwrap()
                    .output_delay();
                let expected = frames * 16_000 / in_hz + delay;
                assert_eq!(valid, expected, "{in_hz} Hz, {frames} frames");
            }
        }
    }
}
