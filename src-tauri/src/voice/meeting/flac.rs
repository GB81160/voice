//! L'audio de la réunion sous forme de fichier FLAC (16 kHz, mono, 16 bits), écrit au fil
//! de l'enregistrement : les trames sont encodées avec `flacenc` toutes les [`FRAME_SAMPLES`]
//! échantillons et ajoutées à la suite, si bien qu'une réunion d'une heure ne reste jamais en mémoire et qu'aucun
//! WAV temporaire n'est écrit.
//!
//! L'en-tête STREAMINFO est réécrit sur place à chaque [`FlacWriter::sync`]
//! et à [`FlacWriter::finish`] : même un fichier interrompu par un plantage indique
//! combien d'audio il contient (jusqu'à la dernière synchronisation).

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, StreamInfo};
use flacenc::config::Encoder;
use flacenc::error::{Verified, Verify};
use flacenc::source::{Fill, FrameBuf};

use super::mixer::to_i16;
use super::SAMPLE_RATE;

/// Échantillons par trame FLAC (la taille de bloc par défaut de l'encodeur de référence).
pub const FRAME_SAMPLES: usize = 4096;
const BITS_PER_SAMPLE: usize = 16;
/// « fLaC », l'en-tête du bloc STREAMINFO et ses 34 octets.
const HEADER_LEN: usize = 4 + 4 + 34;

#[derive(Debug, thiserror::Error)]
pub enum FlacError {
    #[error("écriture du fichier audio impossible : {0}")]
    Io(#[from] std::io::Error),
    #[error("encodage FLAC impossible : {0}")]
    Encode(String),
}

/// Tailles de trame vues jusqu'ici, pour STREAMINFO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameSizes {
    min: u32,
    max: u32,
}

/// Les 42 octets qui ouvrent le fichier : le marqueur « fLaC » et un bloc STREAMINFO
/// (le seul bloc de métadonnées). Des tailles de trame à 0 et un MD5 rempli de zéros
/// signifient « inconnu », comme le format le permet.
fn header(total_samples: u64, frames: Option<FrameSizes>) -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[..4].copy_from_slice(b"fLaC");
    // Dernier bloc de métadonnées, type 0 (STREAMINFO), long de 34 octets.
    out[4] = 0x80;
    out[5..8].copy_from_slice(&[0, 0, 34]);
    let info = &mut out[8..];
    let block = u16::try_from(FRAME_SAMPLES)
        .unwrap_or(u16::MAX)
        .to_be_bytes();
    info[0..2].copy_from_slice(&block);
    info[2..4].copy_from_slice(&block);
    let (min_frame, max_frame) = frames.map_or((0, 0), |f| (f.min, f.max));
    info[4..7].copy_from_slice(&min_frame.min(0xFF_FFFF).to_be_bytes()[1..]);
    info[7..10].copy_from_slice(&max_frame.min(0xFF_FFFF).to_be_bytes()[1..]);
    // 20 bits de fréquence d'échantillonnage, 3 de canaux moins 1 (0 : mono), 5 de bits par
    // échantillon moins 1, 36 de nombre total d'échantillons : 64 bits.
    let total = total_samples.min((1 << 36) - 1);
    let packed: u64 = (u64::from(SAMPLE_RATE) << 44) | ((BITS_PER_SAMPLE as u64 - 1) << 36) | total;
    info[10..18].copy_from_slice(&packed.to_be_bytes());
    // info[18..34] : MD5 laissé à zéro (non calculé).
    out
}

/// Un fichier FLAC en cours d'écriture.
pub struct FlacWriter {
    file: BufWriter<File>,
    config: Verified<Encoder>,
    stream_info: StreamInfo,
    /// Échantillons en attente d'une trame entière.
    pending: Vec<i32>,
    frame_number: usize,
    total_samples: u64,
    frame_sizes: Option<FrameSizes>,
    sink: ByteSink,
}

impl FlacWriter {
    /// Crée (ou remplace) le fichier à `path`.
    pub fn create(path: &Path) -> Result<Self, FlacError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = BufWriter::new(File::create(path)?);
        file.write_all(&header(0, None))?;
        let config = Encoder::default()
            .into_verified()
            .map_err(|(_, e)| FlacError::Encode(e.to_string()))?;
        let stream_info = StreamInfo::new(SAMPLE_RATE as usize, 1, BITS_PER_SAMPLE)
            .map_err(|e| FlacError::Encode(e.to_string()))?;
        Ok(Self {
            file,
            config,
            stream_info,
            pending: Vec::with_capacity(FRAME_SAMPLES),
            frame_number: 0,
            total_samples: 0,
            frame_sizes: None,
            sink: ByteSink::new(),
        })
    }

    /// Ajoute des échantillons mono à 16 kHz ; les trames entières sont encodées et écrites.
    pub fn write(&mut self, samples: &[f32]) -> Result<(), FlacError> {
        for &sample in samples {
            self.pending.push(to_i16(sample));
            if self.pending.len() == FRAME_SAMPLES {
                self.encode_pending()?;
            }
        }
        Ok(())
    }

    /// Écrit les octets en tampon et met l'en-tête à jour sur place.
    pub fn sync(&mut self) -> Result<(), FlacError> {
        self.file.flush()?;
        let end = self.file.get_mut().stream_position()?;
        let header = header(self.total_samples, self.frame_sizes);
        let inner = self.file.get_mut();
        inner.seek(SeekFrom::Start(0))?;
        inner.write_all(&header)?;
        inner.seek(SeekFrom::Start(end))?;
        Ok(())
    }

    /// Encode la dernière trame, plus courte, et complète l'en-tête.
    pub fn finish(mut self) -> Result<u64, FlacError> {
        if !self.pending.is_empty() {
            self.encode_pending()?;
        }
        self.sync()?;
        self.file.get_mut().sync_all()?;
        Ok(self.total_samples)
    }

    fn encode_pending(&mut self) -> Result<(), FlacError> {
        let count = self.pending.len();
        let mut framebuf =
            FrameBuf::with_size(1, FRAME_SAMPLES).map_err(|e| FlacError::Encode(e.to_string()))?;
        framebuf
            .fill_interleaved(&self.pending)
            .map_err(|e| FlacError::Encode(e.to_string()))?;
        let frame = flacenc::encode_fixed_size_frame(
            &self.config,
            &framebuf,
            self.frame_number,
            &self.stream_info,
        )
        .map_err(|e| FlacError::Encode(e.to_string()))?;
        self.sink.clear();
        frame
            .write(&mut self.sink)
            .map_err(|e| FlacError::Encode(e.to_string()))?;
        let bytes = self.sink.as_slice();
        self.file.write_all(bytes)?;

        let size = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        self.frame_sizes = Some(match self.frame_sizes {
            None => FrameSizes {
                min: size,
                max: size,
            },
            Some(f) => FrameSizes {
                min: f.min.min(size),
                max: f.max.max(size),
            },
        });
        self.frame_number += 1;
        self.total_samples += count as u64;
        self.pending.clear();
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss)]
mod tests {
    use super::*;

    fn tone(len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (i as f32 * 300.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.4)
            .collect()
    }

    #[test]
    fn header_packs_the_stream_parameters() {
        let bytes = header(16_000, None);
        assert_eq!(&bytes[..4], b"fLaC");
        assert_eq!(bytes[4], 0x80);
        assert_eq!(u32::from_be_bytes([0, bytes[5], bytes[6], bytes[7]]), 34);
        let info = &bytes[8..];
        assert_eq!(u16::from_be_bytes([info[0], info[1]]), 4096);
        let packed = u64::from_be_bytes(info[10..18].try_into().unwrap());
        assert_eq!(packed >> 44, 16_000);
        assert_eq!((packed >> 41) & 0b111, 0); // mono
        assert_eq!((packed >> 36) & 0b1_1111, 15); // 16 bits
        assert_eq!(packed & ((1 << 36) - 1), 16_000);
    }

    #[test]
    fn written_file_is_read_back_by_rodio() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("meetings").join("1.flac");
        let audio = tone(16_000 * 3 + 123);
        let mut writer = FlacWriter::create(&path).unwrap();
        for piece in audio.chunks(1_600) {
            writer.write(piece).unwrap();
        }
        writer.sync().unwrap();
        assert_eq!(writer.finish().unwrap(), audio.len() as u64);

        let file = File::open(&path).unwrap();
        let decoder = rodio::Decoder::try_from(file).unwrap();
        assert_eq!(rodio::Source::sample_rate(&decoder).get(), 16_000);
        assert_eq!(rodio::Source::channels(&decoder).get(), 1);
        let samples: Vec<f32> = decoder.collect();
        assert_eq!(samples.len(), audio.len());
        for (a, b) in audio.iter().zip(&samples) {
            assert!((a - b).abs() < 1e-3);
        }
        // L'audio 16 bits sans perte est bien plus petit que le PCM brut.
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(size < (audio.len() * 2) as u64);
    }

    #[test]
    fn an_empty_meeting_is_a_valid_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2.flac");
        let writer = FlacWriter::create(&path).unwrap();
        assert_eq!(writer.finish().unwrap(), 0);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), HEADER_LEN as u64);
    }
}
