//! Échecs sur le faux backend : issues, chien de garde, gestionnaire
//! d'échec et attentes bornées.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use super::support::{
    self, Chunks, fake, open, open_notified, open_with, push_idle, ramp, start, stop_with_boundary,
    timeouts,
};
use crate::backend::{BackendError, BackendErrorKind, fake::Gate};
use crate::capture::watchdog::CheckTime;
use crate::{
    AudioChunk, CollectingSink, EndReason, Error, ErrorKind, Recorder, RecorderConfig, Sink,
};

fn passthrough() -> RecorderConfig {
    RecorderConfig {
        frames_per_chunk: Some(160),
        ..RecorderConfig::default()
    }
}

fn lost() -> BackendError {
    BackendError::new(
        BackendErrorKind::DeviceNotAvailable,
        "kAudioHardwareBadDeviceError",
    )
}

fn recorder_failed(reason: &EndReason) -> &Error {
    match reason {
        EndReason::RecorderFailed(error) => error,
        other => panic!("expected RecorderFailed, got {other:?}"),
    }
}

#[test]
fn device_loss_during_a_recording_keeps_the_audio_and_fails_the_recorder() {
    let fake = fake(16_000, 1);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), timeouts());
    start(&recorder, Chunks::default());
    let audio = ramp(0, 1000);
    assert!(fake.push(&audio));
    thread::sleep(Duration::from_millis(20));
    assert!(fake.report_error(lost()));

    // Le gestionnaire se déclenche aussitôt, avec tout le contexte.
    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::DeviceLost);
    assert_eq!(error.device().unwrap().name, "Fake Mic");
    assert!(error.elapsed().is_some());
    assert_eq!(error.detail(), Some("kAudioHardwareBadDeviceError"));
    let display = error.to_string();
    assert!(
        display.starts_with("Fake Mic (Fake) disconnected ")
            && display.ends_with(" s into the stream: kAudioHardwareBadDeviceError"),
        "{display}"
    );
    // Le flux périmé est détruit.
    support::wait_until("stream torn down", || !fake.is_streaming());

    // stop revient aussitôt, avec l'audio capturé avant l'échec.
    let started = Instant::now();
    let stopped = recorder.stop().expect("stop keeps the audio");
    assert!(started.elapsed() < timeouts().pause_ack);
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::DeviceLost
    );
    assert!(!stopped.is_complete());
    assert_eq!(stopped.sink.real(), audio);

    // Un enregistreur en échec le reste, et start rend le sink.
    let again = recorder.start(Chunks::default()).unwrap_err();
    assert_eq!(again.error.kind(), ErrorKind::DeviceLost);
    assert!(failures.try_recv().is_err(), "the handler fires once");
}

/// Un flux déplacé en silence hors d'une source retirée échoue comme lors d'un débranchement.
#[test]
fn a_device_removed_under_a_running_stream_fails_the_recording() {
    let fake = fake(16_000, 1);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), timeouts());
    start(&recorder, Chunks::default());
    let audio = ramp(0, 1000);
    assert!(fake.push(&audio));
    thread::sleep(Duration::from_millis(20));
    fake.remove_device();

    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::DeviceLost);
    assert_eq!(error.detail(), Some("the fake device was removed"));
    support::wait_until("stream torn down", || !fake.is_streaming());

    let stopped = recorder.stop().expect("stop keeps the audio");
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::DeviceLost
    );
    assert_eq!(stopped.sink.real(), audio);
}

#[test]
fn a_device_removed_while_idle_fails_the_recorder() {
    let fake = fake(16_000, 1);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), timeouts());
    push_idle(&recorder, &fake, &ramp(0, 160));
    fake.remove_device();

    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::DeviceLost);
    let again = recorder.start(Chunks::default()).unwrap_err();
    assert_eq!(again.error.kind(), ErrorKind::DeviceLost);
}

#[test]
fn a_failure_while_idle_surfaces_at_the_next_start() {
    let fake = fake(16_000, 1);
    let recorder: Recorder<CollectingSink> = open(&fake, passthrough());
    assert!(fake.report_error(BackendError::new(
        BackendErrorKind::StreamInvalidated,
        "AUDCLNT_E_RESOURCES_INVALIDATED"
    )));
    support::wait_until("stream torn down", || !fake.is_streaming());
    let error = recorder.start(CollectingSink::new()).unwrap_err();
    assert_eq!(error.error.kind(), ErrorKind::StreamInvalidated);
    assert_eq!(recorder.stop().unwrap_err().kind(), ErrorKind::NotRecording);
    recorder
        .close()
        .expect("close is valid on a failed recorder");
}

#[test]
fn errors_the_stream_survives_are_counted_not_fatal() {
    let fake = fake(16_000, 1);
    let recorder: Recorder<Chunks> = open(&fake, passthrough());
    start(&recorder, Chunks::default());
    for _ in 0..3 {
        assert!(fake.report_error(BackendError::new(BackendErrorKind::Xrun, "xrun")));
    }
    assert!(fake.report_error(BackendError::new(BackendErrorKind::RealtimeDenied, "rt")));
    assert!(fake.push(&ramp(0, 100)));
    let stopped = stop_with_boundary(&recorder, &fake, &[0.5f32]).unwrap();
    assert!(stopped.is_complete());
    assert!(fake.is_streaming());
}

#[test]
fn a_device_that_never_delivers_audio_fails_with_no_audio() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.no_audio = Duration::from_millis(150);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), t);
    start(&recorder, Chunks::default());

    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::NoAudio);
    assert!(!fake.is_streaming());
    let stopped = recorder.stop().expect("stop");
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::NoAudio
    );
    assert!(stopped.sink.chunks.is_empty());
}

#[test]
fn a_slow_sink_and_a_stream_still_running_after_failure_do_not_hold_up_stop() {
    struct Slow;
    impl Sink for Slow {
        fn process_chunk(&mut self, _: AudioChunk<'_>) {
            thread::sleep(Duration::from_millis(2));
        }
    }
    let fake = fake(16_000, 1);
    // Large pour une CI lente ; il suffit que ce soit fini.
    let mut t = timeouts();
    t.stop = Duration::from_secs(10);
    let recorder: Recorder<Slow> = open_with(&fake, passthrough(), t).unwrap();
    // La destruction du flux en échec se bloque, donc son rappel continue d'écrire
    // bien plus vite que le sink ne consomme.
    let gate = fake.hang_teardown();
    start(&recorder, Slow);
    let pushing = AtomicBool::new(true);
    let stopped = thread::scope(|scope| {
        scope.spawn(|| {
            while pushing.load(Ordering::Relaxed) {
                fake.push(&[0.1f32; 1_600]);
                thread::sleep(Duration::from_millis(1));
            }
        });
        // Laisse un arriéré se former, puis échoue avec le rappel encore actif.
        thread::sleep(Duration::from_millis(100));
        assert!(fake.report_error(lost()));
        support::wait_until("the failure is recorded", || {
            recorder.engine.shared.failure().is_some()
        });
        let stopped = recorder.stop();
        pushing.store(false, Ordering::Relaxed);
        stopped
    });
    // La vidange de l'échec ne doit pas courir après le rappel indéfiniment.
    let stopped = stopped.expect("stop returns the recording");
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::DeviceLost
    );
    gate.open();
}

#[test]
fn empty_callbacks_do_not_count_as_audio() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.no_audio = Duration::from_millis(150);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), t);
    start(&recorder, Chunks::default());

    let deadline = Instant::now() + support::WAIT;
    let error = loop {
        fake.push::<f32>(&[]);
        if let Ok(error) = failures.try_recv() {
            break error;
        }
        assert!(Instant::now() < deadline, "no failure notification");
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(error.kind(), ErrorKind::NoAudio);
    recorder.stop().expect("stop");
}

#[test]
fn a_device_that_stops_calling_back_fails_with_stalled() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.stall = Duration::from_millis(150);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), t);
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 500)));

    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::Stalled);
    let stopped = recorder.stop().expect("stop");
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::Stalled
    );
    assert_eq!(stopped.sink.real(), ramp(0, 500));
}

#[test]
fn a_healthy_idle_or_stopping_stream_is_not_mistaken_for_a_stall() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.stall = Duration::from_millis(100);
    t.no_audio = Duration::from_millis(100);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), t);
    // Les rappels continuent d'arriver, y compris pendant que la pause du stop rend le
    // rappel muet, pendant plusieurs délais de calage.
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut cycles = 0;
    while Instant::now() < deadline {
        start(&recorder, Chunks::default());
        assert!(fake.push(&[0.1f32; 32]));
        thread::scope(|scope| {
            let stopping = scope.spawn(|| recorder.stop());
            while !stopping.is_finished() {
                fake.push(&[0.2f32; 32]);
                thread::sleep(Duration::from_millis(1));
            }
            assert!(stopping.join().unwrap().unwrap().is_complete());
        });
        push_idle(&recorder, &fake, &[0.0f32; 16]);
        cycles += 1;
    }
    assert!(cycles > 3);
    assert!(failures.try_recv().is_err(), "no false positive");
}

#[test]
fn callbacks_stopping_during_stop_fail_with_stalled_and_keep_the_audio() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.pause_ack = Duration::from_millis(150);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), t);
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 700)));

    // Aucun rappel n'arrive pour acquitter la pause.
    let stopped = recorder.stop().expect("stop keeps the audio");
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::Stalled
    );
    assert_eq!(stopped.sink.real(), ramp(0, 700));
    assert_eq!(
        failures.recv_timeout(support::WAIT).unwrap().kind(),
        ErrorKind::Stalled
    );
    support::wait_until("stream torn down", || !fake.is_streaming());
}

#[test]
fn a_device_failure_during_the_stop_handshake_is_not_misreported_as_stalled() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.pause_ack = Duration::from_secs(3);
    t.stop = Duration::from_secs(4);
    let recorder: Recorder<Chunks> = open_with(&fake, passthrough(), t).unwrap();
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 300)));
    let started = Instant::now();
    let stopped = thread::scope(|scope| {
        let stopping = scope.spawn(|| recorder.stop());
        support::wait_until("pause requested", || {
            support::transport(&recorder)
                .pause_requested
                .load(std::sync::atomic::Ordering::Acquire)
        });
        assert!(fake.report_error(lost()));
        stopping.join().unwrap()
    })
    .expect("stop");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "did not wait out the pause bound"
    );
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::DeviceLost
    );
    assert_eq!(stopped.sink.real(), ramp(0, 300));
}

/// Un sink qui panique à sa `n`-ième tranche.
#[derive(Debug)]
struct PanicsAt(usize, Chunks);
impl Sink for PanicsAt {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        if self.1.chunks.len() == self.0 {
            panic!("sink bug at chunk {}", self.0);
        }
        self.1.process_chunk(chunk);
    }
}

#[test]
fn a_sink_panic_ends_only_the_recording() {
    let fake = fake(16_000, 1);
    let (recorder, failures) = open_notified::<PanicsAt>(&fake, passthrough(), timeouts());
    start(&recorder, PanicsAt(2, Chunks::default()));
    assert!(fake.push(&ramp(0, 160 * 5)));
    let stopped = stop_with_boundary(&recorder, &fake, &[0.0f32]).unwrap();

    match &stopped.end_reason {
        EndReason::SinkPanicked(message) => assert_eq!(message, "sink bug at chunk 2"),
        other => panic!("expected SinkPanicked, got {other:?}"),
    }
    // Le sink revient avec ce qu'il a recueilli avant la panique.
    assert_eq!(stopped.sink.1.chunks.len(), 2);
    assert!(!stopped.is_complete());

    // L'enregistreur va bien.
    start(&recorder, PanicsAt(usize::MAX, Chunks::default()));
    assert!(fake.push(&ramp(0, 200)));
    let stopped = stop_with_boundary(&recorder, &fake, &[0.5f32]).unwrap();
    assert!(stopped.is_complete());
    assert_eq!(stopped.sink.1.valid_frames(), 201);
    assert!(
        failures.try_recv().is_err(),
        "a sink panic is not a recorder failure"
    );
}

#[test]
fn a_slot_held_by_a_recording_that_ended_on_its_own_waits_for_stop() {
    let fake = fake(16_000, 1);
    let recorder: Recorder<PanicsAt> = open(&fake, passthrough());
    start(&recorder, PanicsAt(0, Chunks::default()));
    assert!(fake.push(&ramp(0, 320)));
    thread::sleep(Duration::from_millis(50));
    // Terminé par la panique, mais occupe toujours l'emplacement.
    let error = recorder.start(PanicsAt(0, Chunks::default())).unwrap_err();
    assert_eq!(error.error.kind(), ErrorKind::AlreadyRecording);
    let stopped = recorder.stop().expect("stop");
    assert!(matches!(stopped.end_reason, EndReason::SinkPanicked(_)));
}

/// Un sink qui se bloque sur sa première tranche jusqu'à l'ouverture de la barrière.
#[derive(Debug)]
struct Blocks(Gate, Arc<Mutex<bool>>);
impl Sink for Blocks {
    fn process_chunk(&mut self, _: AudioChunk<'_>) {
        *self.1.lock().unwrap() = true;
        self.0.wait();
    }
}

#[test]
fn a_sink_that_never_returns_is_caught_by_the_heartbeat() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.heartbeat = Duration::from_millis(200);
    let (recorder, failures) = open_notified::<Blocks>(&fake, passthrough(), t);
    let gate = Gate::default();
    let entered = Arc::new(Mutex::new(false));
    start(&recorder, Blocks(gate.clone(), Arc::clone(&entered)));
    assert!(fake.push(&ramp(0, 320)));

    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::SinkStalled);
    // Le flux est quand même détruit : le fil du périphérique ne fait jamais tourner le sink.
    support::wait_until("stream torn down", || !fake.is_streaming());

    let started = Instant::now();
    let error = recorder.stop().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::SinkStalled);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "stop returns at once"
    );
    let again = recorder
        .start(Blocks(gate.clone(), Arc::clone(&entered)))
        .unwrap_err();
    assert_eq!(again.error.kind(), ErrorKind::SinkStalled);

    // close est borné même quand le fil de livraison est coincé dans le sink.
    let started = Instant::now();
    recorder.close().expect("close");
    assert!(started.elapsed() < Duration::from_secs(2));
    gate.open();
}

#[test]
fn a_sink_that_never_returns_is_caught_by_the_stop_deadline() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.stop = Duration::from_millis(700);
    let (recorder, failures) = open_notified::<Blocks>(&fake, passthrough(), t);
    let gate = Gate::default();
    let entered = Arc::new(Mutex::new(false));
    start(&recorder, Blocks(gate.clone(), Arc::clone(&entered)));

    // Le sink se bloque d'abord dans la vidange du stop.
    let result = thread::scope(|scope| {
        let stopping = scope.spawn(|| recorder.stop());
        support::wait_until("pause requested", || {
            support::transport(&recorder)
                .pause_requested
                .load(std::sync::atomic::Ordering::Acquire)
        });
        assert!(fake.push(&ramp(0, 320)));
        stopping.join().unwrap()
    });
    assert!(*entered.lock().unwrap());
    assert_eq!(result.unwrap_err().kind(), ErrorKind::SinkStalled);
    assert_eq!(
        failures.recv_timeout(support::WAIT).unwrap().kind(),
        ErrorKind::SinkStalled
    );
    support::wait_until("stream torn down", || !fake.is_streaming());
    // L'emplacement a été libéré et l'enregistreur a échoué.
    let again = recorder
        .start(Blocks(gate.clone(), Arc::clone(&entered)))
        .unwrap_err();
    assert_eq!(again.error.kind(), ErrorKind::SinkStalled);
    gate.open();
}

#[test]
fn the_failure_handler_is_called_once_even_when_it_panics() {
    let fake = fake(16_000, 1);
    let calls = Arc::new(Mutex::new(0));
    let counted = Arc::clone(&calls);
    let recorder: Recorder<CollectingSink> = support::open_handled(
        &fake,
        passthrough(),
        Some(Box::new(move |_| {
            *counted.lock().unwrap() += 1;
            panic!("handler bug");
        })),
        timeouts(),
    )
    .unwrap();
    // Un échec juste après l'ouverture, puis d'autres erreurs.
    assert!(fake.report_error(lost()));
    support::wait_until("handler called", || *calls.lock().unwrap() == 1);
    fake.report_error(lost());
    thread::sleep(Duration::from_millis(50));
    assert_eq!(*calls.lock().unwrap(), 1);
    // La panique du gestionnaire n'affecte pas l'enregistreur.
    let error = recorder.start(CollectingSink::new()).unwrap_err();
    assert_eq!(error.error.kind(), ErrorKind::DeviceLost);
    recorder.close().unwrap();
}

/// Une panique du backend sur le fil du périphérique emporte le chien de garde, donc
/// l'enregistreur doit échouer aussitôt au lieu de paraître sain jusqu'au `stop`.
#[test]
fn a_panic_on_the_device_thread_fails_the_recorder_and_notifies() {
    let fake = fake(16_000, 1);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), timeouts());
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 1000)));
    fake.panic_in_check_device();

    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::Processing);
    assert_eq!(
        error.detail(),
        Some("the device thread panicked: fake backend bug")
    );
    support::wait_until("stream torn down", || !fake.is_streaming());

    let stopped = recorder.stop().expect("stop keeps the audio");
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::Processing
    );
    assert_eq!(stopped.sink.real(), ramp(0, 1000));
    recorder.close().unwrap();
}

/// Une panique de la bibliothèque sur le fil de livraison donne `Processing`, signalé
/// aussitôt, et non `SinkStalled` quand le battement de cœur s'en aperçoit.
#[test]
fn a_panic_on_the_delivery_thread_outside_the_sink_is_not_blamed_on_the_sink() {
    let fake = fake(16_000, 1);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), timeouts());
    start(&recorder, Chunks::default());
    support::transport(&recorder)
        .panic_delivery
        .store(true, Ordering::Release);

    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::Processing);
    assert_eq!(
        error.detail(),
        Some("the delivery thread panicked: injected delivery thread panic")
    );
    support::wait_until("stream torn down", || !fake.is_streaming());
    assert_eq!(recorder.stop().unwrap_err().kind(), ErrorKind::Processing);
    recorder.close().unwrap();
}

#[test]
fn the_failure_handler_can_stop_and_close_the_recorder() {
    let fake = fake(16_000, 1);
    let slot: Arc<Mutex<Option<Recorder<Chunks>>>> = Arc::new(Mutex::new(None));
    let (done_tx, done_rx) = mpsc::channel();
    let handler_slot = Arc::clone(&slot);
    let recorder = support::open_handled(
        &fake,
        passthrough(),
        Some(Box::new(move |_| {
            let recorder = handler_slot.lock().unwrap().take().unwrap();
            let stopped = recorder.stop();
            let closed = recorder.close();
            let _ = done_tx.send((stopped.map(|s| s.sink.real()), closed));
        })),
        timeouts(),
    )
    .unwrap();
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 400)));
    *slot.lock().unwrap() = Some(recorder);
    assert!(fake.report_error(lost()));

    let (stopped, closed) = done_rx
        .recv_timeout(support::WAIT)
        .expect("handler finished");
    assert_eq!(stopped.expect("stop from the handler"), ramp(0, 400));
    closed.expect("close from the handler");
    assert!(!fake.is_streaming());
}

#[test]
fn open_failures_map_to_their_kinds_and_leave_no_stream() {
    let cases = [
        (
            BackendErrorKind::PermissionDenied,
            "Failed to build input stream: Unauthorized",
            ErrorKind::PermissionDenied,
        ),
        (
            BackendErrorKind::DeviceNotAvailable,
            "No input device found",
            ErrorKind::DeviceUnavailable,
        ),
        (
            BackendErrorKind::DeviceBusy,
            "AUDCLNT_E_DEVICE_IN_USE",
            ErrorKind::DeviceBusy,
        ),
        (
            BackendErrorKind::Other,
            "something else",
            ErrorKind::Backend,
        ),
    ];
    for (backend_kind, message, kind) in cases {
        let fake = fake(16_000, 1);
        fake.fail_next_open(BackendError::new(backend_kind, message));
        let error = open_with::<CollectingSink>(&fake, passthrough(), timeouts())
            .err()
            .expect("open fails");
        assert_eq!(error.kind(), kind, "{message}");
        // Le message de la plateforme, après l'endroit où accorder l'accès en cas de refus.
        assert!(error.detail().unwrap().ends_with(message), "{error}");
        assert_eq!(
            error.elapsed(),
            None,
            "open failures happen before the stream"
        );
        assert!(!fake.is_streaming());
    }

    let fake = fake(16_000, 1);
    let error = open_with::<CollectingSink>(
        &fake,
        RecorderConfig {
            device: Some("fake:nope".into()),
            ..passthrough()
        },
        timeouts(),
    )
    .err()
    .unwrap();
    assert_eq!(error.kind(), ErrorKind::DeviceUnavailable);
}

#[test]
fn a_hanging_open_times_out_and_the_late_stream_releases_itself() {
    let fake = fake(16_000, 1);
    let gate = fake.hang_next_start();
    let mut t = timeouts();
    t.open = Duration::from_millis(200);
    let started = Instant::now();
    let error = open_with::<CollectingSink>(&fake, passthrough(), t)
        .err()
        .expect("open times out");
    assert_eq!(error.kind(), ErrorKind::OpenTimedOut);
    assert!(started.elapsed() < Duration::from_secs(1));

    // L'appel à la plateforme se termine plus tard ; le flux est libéré aussitôt.
    gate.open();
    support::wait_until("the late stream started", || fake.streams_started() == 1);
    support::wait_until("the late stream released", || !fake.is_streaming());
}

#[test]
fn a_hanging_teardown_makes_close_time_out() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.close = Duration::from_millis(200);
    let recorder: Recorder<CollectingSink> = open_with(&fake, passthrough(), t).unwrap();
    let gate = fake.hang_teardown();
    let started = Instant::now();
    let error = recorder.close().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::CloseTimedOut);
    assert!(started.elapsed() < Duration::from_secs(1));
    gate.open();
    support::wait_until("the stream is finally released", || !fake.is_streaming());
}

#[test]
fn denied_microphone_access_fails_open_instead_of_recording_silence() {
    let fake = fake(16_000, 1);
    fake.set_permission(crate::Permission::Denied);
    let error = open_with::<CollectingSink>(&fake, passthrough(), timeouts())
        .err()
        .expect("open fails");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert_eq!(error.device().unwrap().name, "Fake Mic");
    assert!(
        error
            .detail()
            .unwrap()
            .to_lowercase()
            .contains("privacy & security")
    );
    assert_eq!(fake.streams_started(), 0, "no stream was built");

    // Pas encore demandé : l'ouverture se fait.
    fake.set_permission(crate::Permission::NotDetermined);
    open_with::<CollectingSink>(&fake, passthrough(), timeouts()).expect("opens");
}

#[test]
fn access_revoked_while_open_fails_the_recorder_at_start() {
    let fake = fake(16_000, 1);
    let (recorder, failures) = open_notified::<CollectingSink>(&fake, passthrough(), timeouts());
    fake.set_permission(crate::Permission::Denied);

    let error = recorder.start(CollectingSink::new()).unwrap_err();
    assert_eq!(error.error.kind(), ErrorKind::PermissionDenied);
    assert_eq!(
        failures.recv_timeout(support::WAIT).unwrap().kind(),
        ErrorKind::PermissionDenied
    );
    support::wait_until("stream torn down", || !fake.is_streaming());
    // Un enregistreur en échec le reste, même si l'accès revient.
    fake.set_permission(crate::Permission::Granted);
    assert_eq!(
        recorder
            .start(CollectingSink::new())
            .unwrap_err()
            .error
            .kind(),
        ErrorKind::PermissionDenied
    );
}

/// WASAPI refuse lui-même un flux refusé, donc les réglages de confidentialité (qui peuvent
/// être périmés, ou outrepassés par une stratégie) n'y bloquent jamais une ouverture ni un démarrage.
#[test]
fn a_denied_status_does_not_block_a_platform_that_refuses_denied_streams() {
    let fake = fake(16_000, 1);
    fake.set_denial_fails_stream();
    fake.set_permission(crate::Permission::Denied);
    let recorder: Recorder<Chunks> = open(&fake, passthrough());
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 100)));
    let stopped = stop_with_boundary(&recorder, &fake, &[0.5f32]).unwrap();
    assert!(stopped.is_complete());
}

/// Windows fait échouer un flux révoqué avec le code de débranchement.
#[test]
fn access_revoked_while_recording_is_reported_as_denied_not_as_an_unplug() {
    let fake = fake(16_000, 1);
    fake.set_denial_fails_stream();
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), timeouts());
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 100)));

    fake.set_permission(crate::Permission::Denied);
    assert!(fake.report_error(lost()));
    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    let detail = error.detail().unwrap();
    assert!(
        detail.to_lowercase().contains("privacy & security"),
        "{detail}"
    );
    assert!(detail.contains("kAudioHardwareBadDeviceError"), "{detail}");

    let stopped = recorder.stop().expect("stop");
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(stopped.sink.valid_frames(), 100);
}

/// Un statut refusé peut être périmé ; il ne réétiquette que le code de débranchement que WASAPI
/// utilise pour la révocation, pas un débranchement avec accès accordé ni d'autres erreurs.
#[test]
fn only_an_unplug_while_denied_is_relabeled_as_denied() {
    for (permission, reported, kind) in [
        (crate::Permission::Granted, lost(), ErrorKind::DeviceLost),
        (
            crate::Permission::Denied,
            BackendError::new(
                BackendErrorKind::StreamInvalidated,
                "Element not found. (os error -2147023728)",
            ),
            ErrorKind::StreamInvalidated,
        ),
    ] {
        let fake = fake(16_000, 1);
        fake.set_denial_fails_stream();
        fake.set_permission(permission);
        let (_recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), timeouts());
        assert!(fake.report_error(reported));
        let error = failures
            .recv_timeout(support::WAIT)
            .expect("failure handler");
        assert_eq!(error.kind(), kind);
    }
}

/// Rappels interrompus hors enregistrement, puis repris.
#[test]
fn a_stall_while_idle_is_not_a_failure() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.stall = Duration::from_millis(100);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), t);
    push_idle(&recorder, &fake, &ramp(0, 160));
    // « Endormi » : aucun rappel pendant plusieurs délais de calage.
    thread::sleep(Duration::from_millis(400));
    assert!(
        failures.try_recv().is_err(),
        "an idle stall failed the recorder"
    );
    assert!(fake.is_streaming());

    // « Réveillé » : les rappels reprennent et un enregistrement fonctionne.
    push_idle(&recorder, &fake, &ramp(0, 160));
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 500)));
    let stopped = stop_with_boundary(&recorder, &fake, &[0.5f32]).unwrap();
    assert!(stopped.is_complete());
    assert_eq!(stopped.sink.valid_frames(), 501);
}

/// Windows gèle le processus pendant la veille ; `stop` peut s'exécuter avant la
/// prochaine vérification du chien de garde et doit quand même faire échouer l'enregistrement.
#[test]
fn a_stop_before_the_watchdog_notices_a_suspension_fails_the_recording() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.stall = Duration::from_millis(100);
    // Le chien de garde ne fait jamais de tic de lui-même : « suspendu » tout du long.
    t.watchdog_tick = Duration::from_secs(60);
    let recorder = open_with::<Chunks>(&fake, passthrough(), t).expect("open");
    start(&recorder, Chunks::default());
    assert!(fake.push(&ramp(0, 160)));
    *recorder.engine.shared.watchdog_checked_at.lock().unwrap() = CheckTime::now();
    thread::sleep(Duration::from_millis(200));

    // « Réveillé » : les rappels reprennent, et stop passe en premier.
    assert!(fake.push(&ramp(160, 160)));
    let stopped = recorder.stop().expect("stop");
    let error = recorder_failed(&stopped.end_reason);
    assert_eq!(error.kind(), ErrorKind::Stalled);
    assert!(error.detail().unwrap().contains("suspended"), "{error}");
    // L'audio d'avant la coupure est gardé.
    assert!(stopped.sink.valid_frames() >= 160);
}

#[test]
fn a_recording_started_during_a_stall_gets_the_full_bound_to_resume() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.stall = Duration::from_millis(300);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), t);
    push_idle(&recorder, &fake, &ramp(0, 160));
    thread::sleep(Duration::from_millis(600));

    // Commencé longtemps après le dernier rappel ; l'audio reprend dans le délai.
    start(&recorder, Chunks::default());
    thread::sleep(Duration::from_millis(100));
    assert!(fake.push(&ramp(0, 400)));
    let stopped = stop_with_boundary(&recorder, &fake, &[0.5f32]).unwrap();
    assert!(stopped.is_complete(), "{:?}", stopped.end_reason);
    assert!(failures.try_recv().is_err());
}

#[test]
fn a_stall_that_lasts_into_a_recording_fails_with_stalled() {
    let fake = fake(16_000, 1);
    let mut t = timeouts();
    t.stall = Duration::from_millis(300);
    let (recorder, failures) = open_notified::<Chunks>(&fake, passthrough(), t);
    push_idle(&recorder, &fake, &ramp(0, 160));
    thread::sleep(Duration::from_millis(600));

    let started = Instant::now();
    start(&recorder, Chunks::default());
    let error = failures
        .recv_timeout(support::WAIT)
        .expect("failure handler");
    assert_eq!(error.kind(), ErrorKind::Stalled);
    // Compté depuis le début de l'enregistrement, pas depuis le dernier rappel.
    assert!(
        started.elapsed() >= Duration::from_millis(280),
        "{:?}",
        started.elapsed()
    );
    let stopped = recorder.stop().expect("stop");
    assert_eq!(
        recorder_failed(&stopped.end_reason).kind(),
        ErrorKind::Stalled
    );
}
