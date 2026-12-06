//! La moitié temps réel de la voie de capture : le corps du rappel et les atomiques
//! qu'il partage avec le fil de livraison.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rtrb::{Consumer, Producer};

use crate::backend::InputSample;

/// Atomiques partagés par le rappel, le fil de livraison et le chien de garde.
#[derive(Default)]
pub(crate) struct CaptureTransportState {
    pub pause_requested: AtomicBool,
    /// Levé après le bloc de frontière de la pause ; les rappels suivants sont écartés.
    pub pause_acknowledged: AtomicBool,
    /// Trames que le rappel n'a pas pu faire entrer dans le tampon circulaire.
    pub overrun_frames: AtomicU64,
    /// Rappels non vides, pendant la pause compris : la progression vue par le chien de garde.
    pub callbacks: AtomicU64,
    /// Tests seulement : commandes Start appliquées, pour que le premier bloc d'un test ne soit pas écarté.
    #[cfg(test)]
    pub starts_applied: std::sync::atomic::AtomicUsize,
    /// Tests seulement : trames vidées en dehors d'un arrêt.
    #[cfg(test)]
    pub frames_drained: std::sync::atomic::AtomicUsize,
    /// Tests seulement : fait paniquer le fil de livraison.
    #[cfg(test)]
    pub panic_delivery: AtomicBool,
}

/// Les canaux du périphérique qui atteignent le tampon circulaire. Résolus et validés à l'ouverture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Routing {
    /// Tous les canaux du périphérique, entrelacés.
    All,
    /// La moyenne de tous les canaux du périphérique.
    MixToMono,
    /// Un canal du périphérique, numéroté à partir de zéro, dans la plage.
    Only(usize),
}

impl Routing {
    /// Échantillons par trame dans le tampon circulaire : K.
    pub(crate) fn output_channels(self, device_channels: usize) -> usize {
        match self {
            Routing::All => device_channels,
            Routing::MixToMono | Routing::Only(_) => 1,
        }
    }
}

/// Corps du rappel temps réel ; voir `DataCallback` pour les règles. En cas de débordement, il
/// écarte des trames entières, sans jamais en couper une.
pub(crate) fn write_input_to_ring<T>(
    data: &[T],
    channels: usize,
    routing: Routing,
    producer: &mut Producer<f32>,
    transport: &CaptureTransportState,
) where
    T: InputSample,
{
    // Les blocs vides ne comptent pas comme progression.
    let frame_count = data.len() / channels;
    if frame_count > 0 {
        transport.callbacks.fetch_add(1, Ordering::Relaxed);
    }

    // Transmet le premier bloc qui voit une pause, puis écarte jusqu'à la reprise.
    if transport.pause_requested.load(Ordering::Acquire)
        && transport.pause_acknowledged.load(Ordering::Acquire)
    {
        return;
    }

    let out_channels = routing.output_channels(channels);
    let writable_frames = (producer.slots() / out_channels).min(frame_count);
    let written = if writable_frames == 0 {
        0
    } else {
        let chunk = producer
            .write_chunk_uninit(writable_frames * out_channels)
            .expect("the producer just reported this many writable slots");
        if channels == 1 {
            chunk.fill_from_iter(
                data.iter()
                    .take(writable_frames)
                    .map(|&sample| sample.to_f32()),
            )
        } else {
            match routing {
                Routing::Only(channel) => chunk.fill_from_iter(
                    data.chunks_exact(channels)
                        .take(writable_frames)
                        .map(|frame| frame[channel].to_f32()),
                ),
                Routing::MixToMono => {
                    chunk.fill_from_iter(data.chunks_exact(channels).take(writable_frames).map(
                        |frame| {
                            frame.iter().map(|&sample| sample.to_f32()).sum::<f32>()
                                / channels as f32
                        },
                    ))
                }
                Routing::All => chunk.fill_from_iter(
                    data.iter()
                        .take(writable_frames * channels)
                        .map(|&sample| sample.to_f32()),
                ),
            }
        }
    };
    debug_assert_eq!(written, writable_frames * out_channels);

    let dropped = frame_count - writable_frames;
    if dropped > 0 {
        transport
            .overrun_frames
            .fetch_add(dropped as u64, Ordering::Relaxed);
    }

    // N'acquitte qu'après la publication de l'écriture de frontière.
    acknowledge_pause_after_write(transport);
}

fn acknowledge_pause_after_write(transport: &CaptureTransportState) {
    if transport.pause_requested.load(Ordering::Acquire) {
        transport.pause_acknowledged.store(true, Ordering::Release);
    }
}

/// Vide jusqu'à `max_samples` du tampon circulaire, seulement par trames entières de `channels`
/// échantillons. Renvoie le nombre d'échantillons consommés.
pub(crate) fn drain_available_samples(
    consumer: &mut Consumer<f32>,
    max_samples: usize,
    channels: usize,
    mut process: impl FnMut(&[f32]),
) -> usize {
    let available = consumer.slots().min(max_samples);
    let available = available - available % channels;
    if available == 0 {
        return 0;
    }

    let chunk = consumer
        .read_chunk(available)
        .expect("reported audio ring slots must be readable");
    let (first, second) = chunk.as_slices();
    if !first.is_empty() {
        process(first);
    }
    if !second.is_empty() {
        process(second);
    }
    chunk.commit_all();
    available
}

#[cfg(test)]
mod tests;
