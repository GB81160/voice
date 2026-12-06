//! Protocole d'échange entre Voice et son processus worker transcribe.cpp.
//!
//! Requête/réponse stricte : chaque [`Request`] reçoit exactement une [`Response`].
//! Chaque message tient en une trame : `[u32 json_len][json][u32 pcm_len][pcm bytes]`
//! (longueurs en little-endian, PCM en f32 little-endian). Le choix de JSON (et non
//! bincode) est délibéré : les impls serde de transcribe-cpp font passer les confiances
//! NaN par `null`, ce qui ne fonctionne qu'avec un format autodescriptif.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use transcribe_cpp::{
    Backend, Capabilities, DeviceType, RunOptions, StreamOptions, StreamText, StreamUpdate,
    Transcript,
};

/// Refuse les trames plus grandes que ceci : une longueur aberrante ne doit pas
/// se transformer en allocation de plusieurs gigaoctets. Une heure de PCM f32 à 16 kHz pèse ~230 Mo.
const MAX_SECTION_BYTES: usize = 1 << 30;
const PCM_BYTES_PER_MINUTE: usize = 16_000 * 4 * 60;

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    /// Première requête envoyée à chaque worker ; il y répond une fois l'init des
    /// backends terminée (avec une erreur s'il n'a enregistré aucun périphérique de calcul).
    /// Avec `list_devices`, le worker énumère aussi ses périphériques de calcul.
    /// Les workers CPU seul qui détiennent un modèle ne listent pas : ils ne
    /// verraient que le CPU.
    Hello {
        list_devices: bool,
    },
    Load {
        path: PathBuf,
        backend: Backend,
        device: DeviceSelector,
    },
    /// Suivie du PCM à transcrire.
    Run {
        options: RunOptions,
    },
    StreamBegin {
        run: RunOptions,
        stream: StreamOptions,
    },
    /// Suivie de la trame PCM à injecter.
    Feed,
    /// `want_language` : renvoie aussi la langue détectée par le modèle (coûte un
    /// instantané de transcription, donc demandé seulement quand ça peut changer le résultat).
    Finalize {
        want_language: bool,
    },
    StreamReset,
}

/// Comment le worker doit choisir le périphérique pour une [`Request::Load`]. Les
/// handles de périphérique sont locaux au processus : le parent désigne donc les
/// périphériques par clé stable ou par index de registre, et le worker les résout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceSelector {
    Auto,
    /// Identité enregistrée issue de [`device_key`]. Se rabat sur la sélection
    /// automatique quand le périphérique n'est plus présent.
    Key(String),
    /// Index de registre issu de `--list-devices`. Échoue si ce n'est pas un périphérique utilisable.
    Index(usize),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    /// `devices` n'est présent que si le hello les a demandés.
    Hello {
        devices: Option<Vec<DeviceInfo>>,
    },
    Loaded(LoadedInfo),
    Transcript(Transcript),
    Fed {
        update: StreamUpdate,
        /// Présent seulement quand le texte validé ou provisoire a changé.
        text: Option<StreamText>,
    },
    Finalized {
        update: StreamUpdate,
        text: StreamText,
        language: Option<String>,
    },
    Ok,
    Error(String),
    /// Un run, un feed ou un finalize a échoué dans le backend de calcul (ex. un
    /// périphérique GPU perdu). Le worker a répondu, mais son backend est peut-être inutilisable.
    BackendError(String),
}

/// Miroir sérialisable de `transcribe_cpp::Device` (qui détient un handle
/// local au processus et n'a donc pas d'impl serde).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    pub description: String,
    pub kind: String,
    pub device_type: DeviceType,
    pub device_id: Option<String>,
    pub memory_total: u64,
    pub index: Option<usize>,
    /// Identité stable pour enregistrer un choix de périphérique ; voir [`device_key`].
    pub key: String,
}

impl DeviceInfo {
    pub fn from_device(device: &transcribe_cpp::Device) -> Self {
        Self {
            name: device.name.clone(),
            description: device.description.clone(),
            kind: device.kind.clone(),
            device_type: device.device_type,
            device_id: device.device_id.clone(),
            memory_total: device.memory_total,
            index: device.index,
            key: device_key(&device.kind, device.device_id.as_deref(), &device.name),
        }
    }

    pub fn label(&self) -> &str {
        if self.description.is_empty() {
            &self.name
        } else {
            &self.description
        }
    }

    pub fn is_gpu(&self) -> bool {
        matches!(self.device_type, DeviceType::Gpu | DeviceType::Igpu)
    }
}

/// Identité persistante du périphérique. Utilise le `device_id` stable du backend
/// quand il existe, son nom sinon (Metal ne fournit pas d'id). Doit rester
/// identique à l'octet près à ce que les versions précédentes ont stocké dans les réglages.
pub fn device_key(kind: &str, device_id: Option<&str>, name: &str) -> String {
    let (identity_kind, identity) = match device_id {
        Some(device_id) => ("id", device_id),
        None => ("name", name),
    };
    serde_json::to_string(&(kind, identity_kind, identity))
        .expect("transcribe device identity is always JSON serializable")
}

/// Ce que le parent doit savoir d'un modèle chargé, lu une seule fois au chargement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedInfo {
    pub arch: String,
    pub variant: String,
    pub backend: String,
    /// Libellé du périphérique auquel le modèle s'est réellement lié.
    pub device: String,
    /// Indique si ce périphérique est un GPU (un plantage y est peut-être la faute du GPU).
    pub on_gpu: bool,
    pub capabilities: Capabilities,
    pub supports_initial_prompt: bool,
    /// Indique si le modèle traite en un seul run un audio plus long que sa fenêtre
    /// native (whisper aujourd'hui) ; l'audio long des autres modèles est découpé par Voice.
    pub supports_long_form: bool,
    pub supports_vocabulary: bool,
}

/// Encode une trame. Refuse une section que le lecteur refuserait : une requête
/// surdimensionnée échoue proprement ici au lieu de tuer le worker (ce qui
/// passerait pour un plantage et serait imputé au GPU).
pub fn encode_message<T: Serialize>(message: &T, pcm: Option<&[f32]>) -> io::Result<Vec<u8>> {
    let json = serde_json::to_vec(message).map_err(io::Error::other)?;
    check_section_len(json.len())?;
    let pcm = pcm.unwrap_or(&[]);
    if check_section_len(pcm.len() * 4).is_err() {
        return Err(io::Error::other(format!(
            "audio too long for one transcription: {} minutes (limit {} minutes)",
            pcm.len() * 4 / PCM_BYTES_PER_MINUTE,
            MAX_SECTION_BYTES / PCM_BYTES_PER_MINUTE,
        )));
    }
    let mut frame = Vec::with_capacity(8 + json.len() + pcm.len() * 4);
    frame.extend_from_slice(&(json.len() as u32).to_le_bytes());
    frame.extend_from_slice(&json);
    frame.extend_from_slice(&((pcm.len() * 4) as u32).to_le_bytes());
    for sample in pcm {
        frame.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(frame)
}

pub fn write_message<T: Serialize>(
    w: &mut impl Write,
    message: &T,
    pcm: Option<&[f32]>,
) -> io::Result<()> {
    w.write_all(&encode_message(message, pcm)?)?;
    w.flush()
}

/// Lit une trame. `Ok(None)` seulement sur une fin de flux propre avant le premier
/// octet d'une trame ; une trame coupée en cours de route est une erreur.
pub fn read_message<T: for<'de> Deserialize<'de>>(
    r: &mut impl Read,
) -> io::Result<Option<(T, Vec<f32>)>> {
    let mut len = [0u8; 4];
    let mut filled = 0;
    while filled < len.len() {
        match r.read(&mut len[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let json = read_section_body(r, len)?;
    let message = serde_json::from_slice(&json).map_err(io::Error::other)?;
    let pcm_bytes = read_section(r)?;
    if pcm_bytes.len() % 4 != 0 {
        return Err(io::Error::other(
            "PCM section is not a whole number of f32s",
        ));
    }
    let pcm = pcm_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    Ok(Some((message, pcm)))
}

fn read_section(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    read_section_body(r, len)
}

fn read_section_body(r: &mut impl Read, len: [u8; 4]) -> io::Result<Vec<u8>> {
    let len = u32::from_le_bytes(len) as usize;
    check_section_len(len)?;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

/// Garde aussi chaque longueur de section dans les limites du préfixe de longueur `u32` de la trame.
fn check_section_len(len: usize) -> io::Result<()> {
    if len > MAX_SECTION_BYTES {
        return Err(io::Error::other(format!("frame section too large: {len}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_message_with_pcm() {
        let mut buf = Vec::new();
        let pcm = [0.0f32, -1.0, 0.5, f32::MIN_POSITIVE];
        write_message(
            &mut buf,
            &Request::Run {
                options: RunOptions::default(),
            },
            Some(&pcm),
        )
        .unwrap();
        let (req, got): (Request, Vec<f32>) = read_message(&mut buf.as_slice()).unwrap().unwrap();
        assert!(matches!(req, Request::Run { .. }));
        assert_eq!(got, pcm);
    }

    #[test]
    fn clean_eof_is_none() {
        let empty: &[u8] = &[];
        assert!(read_message::<Request>(&mut &*empty).unwrap().is_none());
    }

    #[test]
    fn truncated_frame_is_an_error() {
        let mut buf = Vec::new();
        write_message(
            &mut buf,
            &Request::Run {
                options: RunOptions::default(),
            },
            Some(&[0.5f32; 8]),
        )
        .unwrap();
        // Coupure dans le préfixe de longueur, le JSON, la longueur du PCM et le PCM.
        for cut in [1, 3, 6, buf.len() - 34, buf.len() - 1] {
            let partial = &buf[..cut];
            let err = read_message::<Request>(&mut &*partial).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "cut at {cut}");
        }
    }

    #[test]
    fn section_limit_is_inclusive_and_fits_the_length_prefix() {
        assert!(check_section_len(MAX_SECTION_BYTES).is_ok());
        assert!(check_section_len(MAX_SECTION_BYTES + 1).is_err());
        assert!(MAX_SECTION_BYTES <= u32::MAX as usize);
    }

    #[test]
    fn device_key_matches_legacy_format() {
        assert_eq!(
            device_key("metal", None, "Metal"),
            r#"["metal","name","Metal"]"#
        );
        assert_eq!(
            device_key("vulkan", Some("0000:01:00.0"), "Vulkan0"),
            r#"["vulkan","id","0000:01:00.0"]"#
        );
    }
}
