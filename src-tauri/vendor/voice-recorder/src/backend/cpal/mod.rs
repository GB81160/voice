//! Le backend CPAL. Les périphériques s'ouvrent à leur format système par défaut.

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    time::Instant,
};

mod error;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use error::{map_error, map_error_during};

use super::{
    Backend, BackendError, BackendErrorKind, DataCallback, DeviceFormat, ErrorCallback,
    InputSample, InputStream, OpenDevice, SampleFormat,
};
use crate::{InputDevice, Permission};

pub(crate) struct CpalBackend {
    host: cpal::Host,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<cpal::Host>();
    assert_send_sync::<cpal::Device>();
};

impl CpalBackend {
    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<CpalBackend>> = OnceLock::new();
        Arc::clone(SHARED.get_or_init(|| Arc::new(Self::new())))
    }

    /// L'hôte par défaut de cpal : WASAPI sous Windows.
    pub fn new() -> Self {
        Self {
            host: cpal::default_host(),
        }
    }
}

fn device_name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().to_owned())
        .unwrap_or_else(|_| "Unknown".into())
}

/// Les périphériques sans identifiant de backend en reçoivent un, tiré du nom et du rang ("USB Mic#1").
fn enumerate(
    host: &cpal::Host,
    with_channels: bool,
) -> Result<Vec<(InputDevice, cpal::Device)>, BackendError> {
    let default_id = host.default_input_device().and_then(|d| d.id().ok());
    let backend = host.id().name().to_owned();
    let mut occurrences = HashMap::<String, u32>::new();
    let mut out = Vec::new();
    for device in host.input_devices().map_err(map_error)? {
        let name = device_name(&device);
        let occurrence = occurrences.entry(name.clone()).or_default();
        let (id, stable, is_default) = match device.id() {
            Ok(id) => (id.to_string(), true, default_id.as_ref() == Some(&id)),
            Err(_) => (format!("{name}#{occurrence}"), false, false),
        };
        out.push((
            InputDevice {
                id,
                name,
                occurrence: *occurrence,
                backend: backend.clone(),
                is_default,
                id_is_stable: stable,
                channels: if with_channels {
                    device.default_input_config().ok().map(|c| c.channels())
                } else {
                    None
                },
            },
            device,
        ));
        *occurrence += 1;
    }
    Ok(out)
}

impl Backend for CpalBackend {
    fn permission_status(&self) -> Permission {
        super::permission::permission_status()
    }

    fn denial_is_silent(&self) -> bool {
        false
    }

    fn list_input_devices(&self) -> Result<Vec<InputDevice>, BackendError> {
        Ok(enumerate(&self.host, true)?
            .into_iter()
            .map(|(info, _)| info)
            .collect())
    }

    fn open_device(&self, id: Option<&str>) -> Result<Box<dyn OpenDevice>, BackendError> {
        let resolve_started = Instant::now();
        let host = &self.host;
        let (mut info, device) = match id {
            Some(id) => enumerate(host, false)?
                .into_iter()
                .find(|(info, _)| info.id == id)
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::DeviceNotAvailable,
                        format!("No input device with ID {id:?}"),
                    )
                })?,
            None => {
                let default = host.default_input_device().ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::DeviceNotAvailable,
                        "No input device found",
                    )
                })?;
                let id = default.id().ok();
                // Ouvre le périphérique résolu, pas "default" : WASAPI invalide
                // un flux par défaut quand l'utilisateur change de périphérique.
                enumerate(host, false)
                    .ok()
                    .and_then(|devices| {
                        devices
                            .into_iter()
                            .find(|(_, d)| id.is_some() && d.id().ok() == id)
                    })
                    .unwrap_or_else(|| {
                        let info = InputDevice {
                            id: id.as_ref().map_or_else(String::new, ToString::to_string),
                            name: device_name(&default),
                            occurrence: 0,
                            backend: host.id().name().to_owned(),
                            is_default: true,
                            id_is_stable: id.is_some(),
                            channels: None,
                        };
                        (info, default)
                    })
            }
        };

        log::debug!("resolve_device={:?}", resolve_started.elapsed());

        let config_started = Instant::now();
        let config = device
            .default_input_config()
            .map_err(|e| map_error_during("Failed to fetch preferred config", e))?;
        log::debug!("fetch_config={:?}", config_started.elapsed());

        let sample_format = match config.sample_format() {
            cpal::SampleFormat::U8 => SampleFormat::U8,
            cpal::SampleFormat::I8 => SampleFormat::I8,
            cpal::SampleFormat::U16 => SampleFormat::U16,
            cpal::SampleFormat::I16 => SampleFormat::I16,
            cpal::SampleFormat::U24 => SampleFormat::U24,
            cpal::SampleFormat::I24 => SampleFormat::I24,
            cpal::SampleFormat::U32 => SampleFormat::U32,
            cpal::SampleFormat::I32 => SampleFormat::I32,
            cpal::SampleFormat::U64 => SampleFormat::U64,
            cpal::SampleFormat::I64 => SampleFormat::I64,
            cpal::SampleFormat::F32 => SampleFormat::F32,
            cpal::SampleFormat::F64 => SampleFormat::F64,
            sample_format => {
                return Err(BackendError::new(
                    BackendErrorKind::UnsupportedConfig,
                    format!("Unsupported sample format: {sample_format:?}"),
                ));
            }
        };

        info.channels = Some(config.channels());

        Ok(Box::new(CpalOpenDevice {
            info,
            device,
            config,
            format: DeviceFormat {
                sample_rate: config.sample_rate(),
                channels: config.channels(),
                sample_format,
            },
        }))
    }
}

struct CpalOpenDevice {
    info: InputDevice,
    device: cpal::Device,
    config: cpal::SupportedStreamConfig,
    format: DeviceFormat,
}

struct CpalStream {
    _stream: cpal::Stream,
}

impl InputStream for CpalStream {}

impl OpenDevice for CpalOpenDevice {
    fn info(&self) -> &InputDevice {
        &self.info
    }

    fn format(&self) -> DeviceFormat {
        self.format
    }

    fn start(
        self: Box<Self>,
        data: DataCallback,
        error: ErrorCallback,
    ) -> Result<Box<dyn InputStream>, BackendError> {
        let mut config = self.config.config();
        // Marge pour l'audio RDP en rafales ; les rappels gardent la période du périphérique.
        // Ne pas borner à la plage de tampon annoncée : Remote Audio n'annonce que
        // la période du périphérique, pas la capacité du tampon en mode partagé.
        let frames = config.sample_rate / 2;
        log::debug!("requesting {frames}-frame (500 ms) capture buffer from WASAPI");
        config.buffer_size = cpal::BufferSize::Fixed(frames);
        let build_started = Instant::now();
        let device = &self.device;
        let stream = match self.format.sample_format {
            SampleFormat::U8 => build_stream::<u8>(device, config, data, error),
            SampleFormat::I8 => build_stream::<i8>(device, config, data, error),
            SampleFormat::U16 => build_stream::<u16>(device, config, data, error),
            SampleFormat::I16 => build_stream::<i16>(device, config, data, error),
            SampleFormat::U24 => build_stream::<cpal::U24>(device, config, data, error),
            SampleFormat::I24 => build_stream::<cpal::I24>(device, config, data, error),
            SampleFormat::U32 => build_stream::<u32>(device, config, data, error),
            SampleFormat::I32 => build_stream::<i32>(device, config, data, error),
            SampleFormat::U64 => build_stream::<u64>(device, config, data, error),
            SampleFormat::I64 => build_stream::<i64>(device, config, data, error),
            SampleFormat::F32 => build_stream::<f32>(device, config, data, error),
            SampleFormat::F64 => build_stream::<f64>(device, config, data, error),
        }
        .map_err(|e| map_error_during("Failed to build input stream", e))?;
        let build_elapsed = build_started.elapsed();

        let play_started = Instant::now();
        stream
            .play()
            .map_err(|e| map_error_during("Failed to start microphone stream", e))?;
        log::debug!(
            "build_stream={:?} play={:?}",
            build_elapsed,
            play_started.elapsed()
        );
        Ok(Box::new(CpalStream { _stream: stream }))
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut data: DataCallback,
    mut error: ErrorCallback,
) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample + InputSample,
{
    device.build_input_stream(
        config,
        move |samples: &[T], _: &cpal::InputCallbackInfo| data(T::wrap(samples)),
        // N'alloue que pour les erreurs fatales ; voir `map_error`.
        move |e: cpal::Error| error(map_error(e)),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vrai matériel. Lancer avec `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs audio devices"]
    fn lists_and_resolves_real_devices() {
        let backend = CpalBackend::new();
        let devices = backend.list_input_devices().expect("list");
        assert!(!devices.is_empty(), "no input devices");
        assert!(devices.iter().filter(|d| d.is_default).count() <= 1);
        for device in &devices {
            let open = backend
                .open_device(Some(&device.id))
                .expect("resolve by id");
            eprintln!(
                "{} {} [{}] id={} stable={} {:?}",
                if device.is_default { "*" } else { " " },
                device.name,
                device.backend,
                device.id,
                device.id_is_stable,
                open.format()
            );
            assert_eq!(open.info(), device);
        }
        let default = backend.open_device(None).expect("default device");
        assert!(default.info().is_default);
    }
}
