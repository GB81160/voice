//! Tests du rappel, pris comme fonction libre. Les scénarios de la boucle consommatrice
//! sont testés à travers `Recorder` dans `crate::tests`.

use std::sync::atomic::Ordering;

use rtrb::RingBuffer;

use super::{CaptureTransportState, Routing, write_input_to_ring};

#[test]
fn callback_downmixes_or_selects_multichannel_input() {
    let transport = CaptureTransportState::default();
    let (mut average_tx, mut average_rx) = RingBuffer::<f32>::new(4);
    write_input_to_ring(
        &[1.0f32, 3.0, -1.0, 1.0],
        2,
        Routing::MixToMono,
        &mut average_tx,
        &transport,
    );
    let mut averaged = [0.0; 2];
    average_rx
        .pop_entire_slice(&mut averaged)
        .expect("averaged samples");
    assert_eq!(averaged, [2.0, 0.0]);

    let (mut selected_tx, mut selected_rx) = RingBuffer::<f32>::new(4);
    write_input_to_ring(
        &[1.0f32, 3.0, -1.0, 1.0],
        2,
        Routing::Only(1),
        &mut selected_tx,
        &transport,
    );
    let mut selected = [0.0; 2];
    selected_rx
        .pop_entire_slice(&mut selected)
        .expect("selected samples");
    assert_eq!(selected, [3.0, 1.0]);
}

#[test]
fn callback_forwards_boundary_block_then_stays_silent_until_resumed() {
    let (mut producer, mut consumer) = RingBuffer::<f32>::new(8);
    let transport = CaptureTransportState::default();

    // Le bloc en main quand une pause est vue pour la première fois a été capturé avant
    // l'arrêt, donc il est transmis, et seulement ensuite acquitté.
    transport.pause_requested.store(true, Ordering::Release);
    write_input_to_ring(
        &[1.0f32, 2.0],
        1,
        Routing::MixToMono,
        &mut producer,
        &transport,
    );
    assert!(transport.pause_acknowledged.load(Ordering::Acquire));
    assert_eq!(consumer.slots(), 2);

    // Les blocs suivants pendant la pause sont écartés et ne comptent pas comme débordements.
    write_input_to_ring(&[3.0f32], 1, Routing::MixToMono, &mut producer, &transport);
    assert_eq!(consumer.slots(), 2);
    assert_eq!(transport.overrun_frames.load(Ordering::Relaxed), 0);

    // Lever la pause, comme le fait le consommateur avant le retour de stop(), relance la capture.
    transport.pause_acknowledged.store(false, Ordering::Relaxed);
    transport.pause_requested.store(false, Ordering::Release);
    write_input_to_ring(&[4.0f32], 1, Routing::MixToMono, &mut producer, &transport);
    let mut output = [0.0; 3];
    consumer.pop_entire_slice(&mut output).expect("samples");
    assert_eq!(output, [1.0, 2.0, 4.0]);
    assert!(!transport.pause_acknowledged.load(Ordering::Acquire));
}

#[test]
fn overrun_drops_whole_frames_and_counts_frames() {
    // Cinq places libres contiennent deux trames stéréo ; la cinquième place reste vide
    // plutôt que de prendre la moitié de la troisième trame.
    let (mut producer, mut consumer) = RingBuffer::<f32>::new(5);
    let transport = CaptureTransportState::default();

    write_input_to_ring(
        &[1.0f32, -1.0, 2.0, -2.0, 3.0, -3.0],
        2,
        Routing::All,
        &mut producer,
        &transport,
    );

    assert_eq!(consumer.slots(), 4);
    let mut output = [0.0; 4];
    consumer.pop_entire_slice(&mut output).expect("samples");
    assert_eq!(output, [1.0, -1.0, 2.0, -2.0]);
    assert_eq!(transport.overrun_frames.load(Ordering::Relaxed), 1);
}
