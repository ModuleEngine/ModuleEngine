use super::*;
use crate::audio_output::endpoint_sample;
use crate::{HostServiceContext, validate_audio_bytes};
use kira::manager::backend::Renderer;
use module_engine_core::{AUDIO_CUE_EXTENSIONS, HostServiceRequest};
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn service_context<'a>(
    root: &'a Path,
    paths: &'a BTreeMap<String, String>,
) -> HostServiceContext<'a> {
    HostServiceContext {
        asset_root: root,
        asset_paths: paths,
        resolve_relative: |root, relative| Ok(root.join(relative)),
        retired: Arc::new(AtomicBool::new(false)),
    }
}

fn sound(cue: &str) -> GameEvent {
    GameEvent {
        name: "Sound".into(),
        payload: json!({ "cue": cue }),
    }
}

mod contracts {
    use super::*;
    fn control(payload: Value) -> GameEvent {
        GameEvent {
            name: "AudioControl".into(),
            payload,
        }
    }

    #[derive(Default)]
    struct BufferBackend(Option<Renderer>);

    impl Backend for BufferBackend {
        type Settings = ();
        type Error = ();

        fn setup(_: ()) -> Result<(Self, u32), ()> {
            Ok((Self::default(), 48_000))
        }

        fn start(&mut self, renderer: Renderer) -> Result<(), ()> {
            self.0 = Some(renderer);
            Ok(())
        }
    }

    fn render_frames(
        service: &mut AudioService<BufferBackend>,
        frames: u32,
    ) -> impl Iterator<Item = [f32; 2]> + '_ {
        let renderer = service
            .output
            .as_mut()
            .unwrap()
            .manager
            .backend_mut()
            .0
            .as_mut()
            .unwrap();
        renderer.on_start_processing();
        (0..frames).map(move |_| {
            let frame = renderer.process();
            [endpoint_sample(frame.left), endpoint_sample(frame.right)]
        })
    }

    fn render(service: &mut AudioService<BufferBackend>, ms: u32) -> [f32; 2] {
        render_frames(service, ms * 48).fold([0_f32; 2], |[left, right], frame| {
            [left.max(frame[0].abs()), right.max(frame[1].abs())]
        })
    }

    #[test]
    fn cue_aliases_share_decoding_but_keep_their_own_settings() {
        let root = fixtures();
        let paths = [("legacy".into(), "tone.wav".into())].into();
        let context = service_context(&root, &paths);
        let config = parse_config(&json!({
            "event":"Sound", "cue_field":"cue",
            "cues":{
                "a_music":{"path":"asset://legacy", "bus":"music", "looping":true, "fade_in_ms":40},
                "b_click":"tone.wav"
            }
        }))
        .unwrap();
        let service =
            AudioService::<BufferBackend>::new(config, &context, || (), |_| None).unwrap();
        let music = &service.cues["a_music"].sound;
        let click = &service.cues["b_click"].sound;
        assert!(Arc::ptr_eq(&music.frames, &click.frames));
        assert!(music.settings.loop_region.is_some());
        assert!(music.settings.fade_in_tween.is_some());
        assert!(click.settings.loop_region.is_none());
        assert!(click.settings.fade_in_tween.is_none());
    }

    #[test]
    fn decoded_budget_charges_each_resolved_clip_once() {
        let mut clips = BTreeMap::new();
        let path = fixtures().join("tone.wav");
        let mut remaining = decode(&path, MAX_FRAMES).unwrap().frames.len();
        let first = cue_clip(&mut clips, &mut remaining, path.clone()).unwrap();
        assert_eq!(remaining, 0);
        let alias = cue_clip(&mut clips, &mut remaining, path).unwrap();
        assert!(Arc::ptr_eq(&first.frames, &alias.frames));
        assert!(
            cue_clip(&mut clips, &mut remaining, fixtures().join("tone.ogg"))
                .unwrap_err()
                .contains("frame budget")
        );
        assert_eq!(clips.len(), 1);
        assert_eq!(remaining, 0);
    }

    #[test]
    fn binding_decodes_all_formats_and_plays_through_kira() {
        let root = fixtures();
        let paths = [("legacy".into(), "tone.wav".into())].into();
        let context = service_context(&root, &paths);
        let config = parse_config(&json!({
            "event": "Sound", "cue_field": "cue", "control_event": "AudioControl",
            "cues": {"wav":"asset://legacy", "ogg":"tone.ogg", "mp3":"tone.mp3", "flac":"tone.flac"}
        }))
        .unwrap();
        let mut service =
            AudioService::<BufferBackend>::new(config, &context, || (), |_| None).unwrap();
        for extension in AUDIO_CUE_EXTENSIONS {
            let path = root.join(format!("tone.{extension}"));
            validate_audio_bytes(extension, &std::fs::read(&path).unwrap()).unwrap();
            assert!(decode(&path, 30).unwrap_err().contains("frame budget"));
            service.consume(&[sound(extension)]).unwrap();
            let [left, right] = render(&mut service, 220);
            assert!(left > 0.05 && right > 0.05, "{extension}: {left}, {right}");
            assert!(
                (left - right).abs() < 1e-6,
                "{extension}: expected centered mono"
            );
        }
        assert_eq!(service.diagnostics()["played"], 4);
        assert!(service.diagnostics()["output_error"].is_null());
        assert!(validate_audio_bytes("ogg", b"not an audio file").is_err());
    }

    #[test]
    fn preparing_play_opens_only_an_enabled_cued_owner_and_starts_silent() {
        let root = fixtures();
        let paths = BTreeMap::new();
        let context = service_context(&root, &paths);
        let create = |cues| {
            let config =
                parse_config(&json!({"event":"Sound","cue_field":"cue","cues":cues})).unwrap();
            AudioService::<BufferBackend>::new(config, &context, || (), |_| None).unwrap()
        };
        let mut empty = create(json!({}));
        empty.prepare_for_play();
        assert!(empty.output.is_none());

        let mut service = create(json!({"step":"tone.wav"}));
        assert!(service.output.is_none());
        service.set_enabled(false);
        service.prepare_for_play();
        assert!(service.output.is_none());
        service.set_enabled(true);
        service.prepare_for_play();
        assert_eq!(service.played, 0);
        assert_eq!(render(&mut service, 10), [0.; 2]);
        service.consume(&[sound("step")]).unwrap();
        service.prepare_for_play();
        assert!(render(&mut service, 25)[0] > 0.05);
        assert_eq!(service.played, 1);

        service.reset().unwrap();
        assert_eq!(service.played, 0);
        assert_eq!(render(&mut service, 25), [0.; 2]);
        service.stop();
        assert!(service.output.is_none());
        context.retired.store(true, Ordering::Release);
        service.set_enabled(true);
        service.prepare_for_play();
        assert!(service.output.is_none());
    }

    #[test]
    fn gains_spatial_fades_and_retirement_change_kira_rendered_samples() {
        let root = fixtures();
        let paths = BTreeMap::new();
        let context = service_context(&root, &paths);
        let config = || {
            parse_config(&json!({
        "event": "Sound", "cue_field": "cue", "control_event": "AudioControl", "max_voices": 2,
        "cues": {
            "music": {"path":"tone.wav", "bus":"music", "looping":true},
            "effect": {"path":"tone.wav", "looping":true},
            "world": {"path":"tone.wav", "spatial":{"min_distance":1.0,"max_distance":15.0}, "looping":true}
        }
    })).unwrap()
        };
        let create = |context: &HostServiceContext<'_>| {
            AudioService::<BufferBackend>::new(config(), context, || (), |_| None).unwrap()
        };
        let mut left_owner = create(&context);
        let other_context = service_context(&root, &paths);
        let mut right_owner = create(&other_context);
        for service in [&mut left_owner, &mut right_owner] {
            let mut events = vec![sound("music")];
            events.extend(std::iter::repeat_with(|| sound("effect")).take(12));
            service.consume(&events).unwrap();
            assert_eq!(service.diagnostics()["active_voices"], 2);
            assert_eq!(service.diagnostics()["stolen_voices"], 11);
        }
        assert!(render(&mut right_owner, 25)[0] > 0.15);
        let full = render(&mut left_owner, 25)[0];
        left_owner
            .consume(&[control(
                json!({"command":"volume","bus":"sfx","volume":0.0,"fade_ms":20}),
            )])
            .unwrap();
        assert!(render(&mut left_owner, 10)[0] > full / 2.);
        render(&mut left_owner, 30);
        let music_only = render(&mut left_owner, 30)[0];
        assert!(music_only > 0.08 && music_only < full * 0.6);

        left_owner
            .consume(&[
                control(json!({"command":"stop","fade_ms":10})),
                control(json!({"command":"volume","bus":"sfx","volume":1.0})),
            ])
            .unwrap();
        render(&mut left_owner, 35);
        assert_eq!(render(&mut left_owner, 15), [0.; 2]);
        assert!(left_owner.consume(&[sound("world")]).is_err());
        left_owner
            .consume(&[GameEvent {
                name: "Sound".into(),
                payload: json!({"cue":"world", "position":[5.,0.,0.]}),
            }])
            .unwrap();
        let [l, r] = render(&mut left_owner, 30);
        assert!(
            r > 0.005 && r > 1.5 * l && r < music_only / 2.,
            "{l} {r} {music_only}"
        );
        left_owner
            .consume(&[control(
                json!({"command":"listener","position":[10.,0.,0.],"orientation":[0.,0.,0.,1.]}),
            )])
            .unwrap();
        let [l, r] = render(&mut left_owner, 30);
        assert!(l > 1.5 * r);
        context.retired.store(true, Ordering::Release);
        assert_eq!(render(&mut left_owner, 20), [0.; 2]);
        assert!(render(&mut right_owner, 30)[0] > 0.15);
    }

    #[test]
    fn disabled_binding_counts_events_and_start_failure_retries() {
        struct TestEndpoint(BufferBackend);
        impl Backend for TestEndpoint {
            type Settings = bool;
            type Error = &'static str;
            fn setup(available: bool) -> Result<(Self, u32), Self::Error> {
                if available {
                    Ok((Self(BufferBackend::default()), 48_000))
                } else {
                    Err("endpoint")
                }
            }
            fn start(&mut self, renderer: Renderer) -> Result<(), Self::Error> {
                self.0.start(renderer).map_err(|_| "start")
            }
        }
        let root = fixtures();
        let paths = BTreeMap::new();
        let context = service_context(&root, &paths);
        let config = parse_config(&json!({
            "event":"player_action", "cue_field":"audio_id", "control_event":"gain",
            "cues":{"step":"tone.wav"}
        }))
        .unwrap();
        let mut service =
            AudioService::<TestEndpoint>::new(config, &context, || false, |_| None).unwrap();
        let step = GameEvent {
            name: "player_action".into(),
            payload: json!({"audio_id":"step"}),
        };
        service.set_enabled(false);
        service.consume(&[sound("step"), step.clone()]).unwrap();
        assert_eq!(service.diagnostics()["played"], 1);
        assert!(service.diagnostics()["output_error"].is_null());
        service.set_enabled(true);
        for _ in 0..2 {
            assert!(
                service
                    .consume(std::slice::from_ref(&step))
                    .unwrap_err()
                    .contains("endpoint")
            );
            assert!(
                service.diagnostics()["output_error"]
                    .as_str()
                    .unwrap()
                    .contains("endpoint")
            );
        }
        assert!(service.reset().unwrap_err().contains("endpoint"));
        assert!(service.diagnostics()["output_error"].is_null());
        service.prepare_for_play();
        assert!(
            service.diagnostics()["output_error"]
                .as_str()
                .unwrap()
                .contains("endpoint")
        );
        assert_eq!(service.played, 0);
        service.backend_settings = || true;
        service.consume(&[step]).unwrap();
        assert!(service.output.is_some());
        assert!(service.diagnostics()["output_error"].is_null());
        assert_eq!(service.played, 1);
    }

    #[test]
    fn wav_cues_reject_nonfinite_and_peaks_above_24_dbfs() {
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let error =
                validate_audio_bytes("wav", &crate::wav::tests::float32(&[invalid])).unwrap_err();
            assert!(error.contains("NaN or infinite"), "{error}");
        }
        for invalid in [16., -16.] {
            let error =
                validate_audio_bytes("wav", &crate::wav::tests::float32(&[invalid])).unwrap_err();
            assert!(error.contains("exceeds +24 dBFS"), "{error}");
        }
        validate_audio_bytes("wav", &crate::wav::tests::float32(&[15.8, -15.8])).unwrap();
    }

    #[test]
    fn voice_cancellation_matches_f64_at_normal_levels() {
        let root = fixtures();
        let paths = BTreeMap::new();
        let context = service_context(&root, &paths);
        let config = parse_config(&json!({
            "event":"Sound", "cue_field":"cue", "cues":{}, "max_voices":128
        }))
        .unwrap();
        let mut service =
            AudioService::<BufferBackend>::new(config, &context, || (), |_| None).unwrap();
        let mut reference = 0_f64;
        let mut events = Vec::new();
        for (name, value, count) in [
            ("up", 0.141_31, 64),
            ("down", -0.141_31, 63),
            ("tail", -0.126_82, 1),
        ] {
            let wav = crate::wav::tests::float32(&[value; 960]);
            let clip =
                crate::audio_codec::decode_source("wav", std::io::Cursor::new(&wav), 960).unwrap();
            service.cues.insert(
                name.into(),
                Cue {
                    sound: clip,
                    bus: Bus::Sfx,
                    spatial: None,
                },
            );
            events.extend(std::iter::repeat_with(|| sound(name)).take(count));
            reference += f64::from(value) * count as f64;
        }
        service.consume(&events).unwrap();
        assert_eq!(service.diagnostics()["active_voices"], 128);
        let maximum_error = render_frames(&mut service, 480)
            .skip(24)
            .flatten()
            .map(|sample| (f64::from(sample) - reference).abs())
            .fold(0., f64::max);
        eprintln!(
            "128-voice f32 vs f64 peak error {maximum_error:e} ({:.1} dBFS)",
            20. * maximum_error.log10()
        );
        assert!(
            maximum_error <= 1.0e-5,
            "maximum cancellation error {maximum_error:e} exceeds -100 dBFS"
        );
    }

    #[test]
    fn spatial_voices_wait_until_both_kira_reservations_are_free() {
        let root = fixtures();
        let paths = BTreeMap::new();
        let context = service_context(&root, &paths);
        let config = parse_config(&json!({
            "event":"Sound", "cue_field":"cue", "max_voices":2,
            "cues":{"world":{"path":"tone.wav", "looping":true,
                "spatial":{"min_distance":1.0,"max_distance":35.0}}}
        }))
        .unwrap();
        let mut service =
            AudioService::<BufferBackend>::new(config, &context, || (), |_| None).unwrap();
        let emitter = GameEvent {
            name: "Sound".into(),
            payload: json!({"cue":"world","position":[5.,0.,0.]}),
        };
        for _ in 0..3 {
            service
                .consume(&[emitter.clone(), emitter.clone()])
                .unwrap();
        }
        assert_eq!(service.diagnostics()["active_voices"], 2);
        assert_eq!(service.diagnostics()["stolen_voices"], 4);
        for _ in 0..4 {
            render(&mut service, 8);
        }
        service.consume(&[]).unwrap();
        let one_voice = render(&mut service, 12);
        // The first callback marks dropped emitters. The next reclaims them.
        render(&mut service, 8);
        service.consume(&[]).unwrap();
        let two_voices = render(&mut service, 12);
        assert!(
            one_voice[1] > 0.02 && two_voices[1] > 1.4 * one_voice[1],
            "{one_voice:?}, {two_voices:?}"
        );
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "Requires the stand's default output and a confirmed loopback monitor; run sequentially"]
fn native_kira_loopback_receives_bound_cues_within_budget() {
    use cpal::{
        FromSample, Sample, SampleFormat, SizedSample,
        traits::{DeviceTrait, HostTrait, StreamTrait},
    };
    use std::{
        io::{BufWriter, Write},
        sync::{
            Mutex,
            atomic::AtomicUsize,
            mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
        },
        thread,
        time::{Duration, Instant},
    };

    const ONSET: f32 = 0.035;

    struct Onset {
        received: Instant,
        sample_estimate: Instant,
        callback_frames: usize,
    }

    fn require_quiet(hits: &Receiver<Onset>, duration: Duration, label: &str) {
        assert!(
            matches!(hits.recv_timeout(duration), Err(RecvTimeoutError::Timeout)),
            "Loopback needs a quiet live capture before {label}"
        );
    }

    fn require_quiet_start(hits: &Receiver<Onset>) {
        let quiet_window = Duration::from_millis(150);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match hits.recv_timeout(quiet_window) {
                Err(RecvTimeoutError::Timeout) => return,
                Ok(_) if Instant::now() + quiet_window <= deadline => {}
                _ => panic!("Loopback needs 150 ms of quiet live capture before startup"),
            }
        }
    }

    struct CaptureSamples {
        frames: Vec<f32>,
        truncated: bool,
    }

    #[derive(Default)]
    struct CaptureErrors {
        overruns: AtomicUsize,
        fatal: AtomicBool,
    }

    struct Recording {
        path: PathBuf,
        samples: Arc<Mutex<CaptureSamples>>,
        saved: bool,
    }

    impl Recording {
        fn save(&mut self) -> std::io::Result<()> {
            let samples = self.samples.lock().unwrap_or_else(|err| err.into_inner());
            let partial = self.path.with_extension("f32le.partial");
            let mut file = BufWriter::new(std::fs::File::create(&partial)?);
            for sample in &samples.frames {
                file.write_all(&sample.to_le_bytes())?;
            }
            file.flush()?;
            drop(file);
            std::fs::rename(partial, &self.path)?;
            self.saved = true;
            eprintln!(
                "Saved {} interleaved f32le capture samples, truncated: {}",
                samples.frames.len(),
                samples.truncated
            );
            Ok(())
        }
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            if !self.saved
                && let Err(error) = self.save()
            {
                eprintln!(
                    "Could not save loopback capture {}: {error}",
                    self.path.display()
                );
            }
        }
    }

    fn capture<T>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        hits: SyncSender<Onset>,
        recording: Option<Arc<Mutex<CaptureSamples>>>,
        stream_errors: Arc<CaptureErrors>,
    ) -> cpal::Stream
    where
        T: SizedSample + Sample,
        f32: FromSample<T>,
    {
        let channels = usize::from(config.channels);
        let rate = f64::from(config.sample_rate);
        let mut previous = false;
        device
            .build_input_stream(
                config,
                move |input: &[T], info: &cpal::InputCallbackInfo| {
                    let now = Instant::now();
                    let stamp = info.timestamp();
                    let delay = stamp.callback.duration_since(stamp.capture);
                    if let Some(recording) = &recording {
                        let mut samples = recording.lock().unwrap_or_else(|err| err.into_inner());
                        let remaining = samples.frames.capacity() - samples.frames.len();
                        let available = remaining.min(input.len());
                        let complete_frames = available - available % channels;
                        samples.truncated |= complete_frames != input.len();
                        samples.frames.extend(
                            input[..complete_frames]
                                .iter()
                                .map(|sample| sample.to_sample::<f32>()),
                        );
                    }
                    for (offset, frame) in input.chunks_exact(channels).enumerate() {
                        let audible = frame
                            .iter()
                            .any(|sample| sample.to_sample::<f32>().abs() > ONSET);
                        if audible && !previous {
                            let sample_estimate = now.checked_sub(delay).unwrap_or(now)
                                + Duration::from_secs_f64(offset as f64 / rate);
                            let _ = hits.try_send(Onset {
                                received: now,
                                sample_estimate,
                                callback_frames: input.len() / channels,
                            });
                        }
                        previous = audible;
                    }
                },
                move |error| {
                    if error.kind() == cpal::ErrorKind::Xrun {
                        stream_errors.overruns.fetch_add(1, Ordering::Relaxed);
                    } else {
                        stream_errors.fatal.store(true, Ordering::Relaxed);
                    }
                    eprintln!("Audio loopback stream: {error}");
                },
                None,
            )
            .unwrap()
    }

    let native = crate::audio_output::native_host();
    let output = native
        .default_output_device()
        .expect("default output device");
    eprintln!(
        "CPAL output {}, {:?}",
        output.id().unwrap(),
        output.description().unwrap()
    );
    let (monitor, support) = if cfg!(windows) {
        let support = output.default_output_config().unwrap();
        (output, support)
    } else {
        let id = std::env::var("MODULE_ENGINE_AUDIO_LOOPBACK_DEVICE").expect(
            "Set MODULE_ENGINE_AUDIO_LOOPBACK_DEVICE to the confirmed output monitor CPAL ID",
        );
        let id: cpal::DeviceId = id.parse().expect("Valid CPAL monitor device ID");
        assert_eq!(
            native.id(),
            id.host(),
            "Default CPAL host differs from the requested monitor {id}. Requested host error: {:?}",
            cpal::host_from_id(id.host()).err()
        );
        let monitor = native.device_by_id(&id).expect("loopback monitor");
        let support = monitor.default_input_config().unwrap();
        (monitor, support)
    };
    let mut config = support.config();
    if native.id().name() == "PulseAudio"
        && let cpal::SupportedBufferSize::Range { min, max } = *support.buffer_size()
    {
        // Request a 10 ms PulseAudio record fragment. The server's default can
        // add a large delivery delay to this measurement of the output.
        config.buffer_size = cpal::BufferSize::Fixed((config.sample_rate / 100).clamp(min, max));
    }
    eprintln!(
        "CPAL host {:?}, capture {}, config {config:?}, format {:?}",
        native.id(),
        monitor.id().unwrap(),
        support.sample_format()
    );
    let mut recording =
        std::env::var_os("MODULE_ENGINE_AUDIO_PROBE_RECORDING").map(|path| Recording {
            path: path.into(),
            samples: Arc::new(Mutex::new(CaptureSamples {
                frames: Vec::with_capacity(
                    (support.sample_rate() as usize * usize::from(support.channels()) * 12)
                        .min(16_000_000),
                ),
                truncated: false,
            })),
            saved: false,
        });
    let samples = recording
        .as_ref()
        .map(|recording| recording.samples.clone());
    let stream_errors = Arc::new(CaptureErrors::default());
    let (tx, rx) = sync_channel(128);
    let stream = match support.sample_format() {
        SampleFormat::F32 => capture::<f32>(&monitor, config, tx, samples, stream_errors.clone()),
        SampleFormat::I16 => capture::<i16>(&monitor, config, tx, samples, stream_errors.clone()),
        SampleFormat::I32 => capture::<i32>(&monitor, config, tx, samples, stream_errors.clone()),
        format => panic!("Unsupported loopback format {format:?}"),
    };
    stream.play().unwrap();
    require_quiet_start(&rx);

    let root = fixtures();
    let paths = [("legacy".into(), "tone.wav".into())].into();
    let context = service_context(&root, &paths);
    let mut registry = HostServiceRegistry::new();
    install_audio(&mut registry).unwrap();
    let request = HostServiceRequest {
        id: WAV_SERVICE_ID.into(),
        asset_references: ["asset://legacy", "tone.ogg", "tone.mp3", "tone.flac"]
            .map(str::to_owned)
            .into(),
        config: json!({
            "event":"Sound","cue_field":"cue","cues":{
                "wav":"asset://legacy", "ogg":"tone.ogg", "mp3":"tone.mp3", "flac":"tone.flac"
            }
        }),
    };
    let mut service = registry.build(&[request], &context, true).unwrap();
    let mut latencies = Vec::new();
    let mut startup_overruns = 0;
    for (index, name) in std::iter::once("wav")
        .chain(AUDIO_CUE_EXTENSIONS.into_iter().cycle().take(16))
        .enumerate()
    {
        let source = decode(&root.join(format!("tone.{name}")), MAX_FRAMES).unwrap();
        let crossing = source
            .frames
            .iter()
            .position(|frame| endpoint_sample(frame.left).abs() > ONSET)
            .unwrap();
        let source_lead_ms = 1000. * crossing as f64 / f64::from(source.sample_rate);
        thread::sleep(Duration::from_millis(210));
        while rx.try_recv().is_ok() {}
        require_quiet(&rx, Duration::from_millis(50), name);
        if index == 1 {
            // The first cue is a startup diagnostic. Score only the warmed stream.
            startup_overruns = stream_errors.overruns.load(Ordering::Relaxed);
            let sample_offset = recording
                .as_ref()
                .map(|recording| recording.samples.lock().unwrap().frames.len());
            eprintln!(
                "Warm measurement starts at capture sample offset {sample_offset:?}. Startup capture overruns {startup_overruns}"
            );
        }
        let dispatch = Instant::now();
        service.consume(&[sound(name)]).unwrap();
        let deadline = dispatch + Duration::from_secs(2);
        let onset = loop {
            let onset = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("bound cue absent from loopback");
            if onset.received > dispatch {
                break onset;
            }
        };
        // Callback arrival is an upper bound and uses the same clock as dispatch.
        // Keep the device's sample timestamp as a diagnostic for virtual drivers.
        let elapsed = (onset.received - dispatch).as_secs_f64() * 1000.;
        let sample_estimate = if onset.sample_estimate >= dispatch {
            onset.sample_estimate.duration_since(dispatch).as_secs_f64()
        } else {
            -dispatch.duration_since(onset.sample_estimate).as_secs_f64()
        } * 1000.;
        let latency = elapsed - source_lead_ms;
        eprintln!(
            "Cue {name}, dispatch {index}, received onset {elapsed:.3} ms, sample onset estimate {sample_estimate:.3} ms, decoded source lead-in {source_lead_ms:.3} ms, output upper bound {latency:.3} ms, callback frames {}",
            onset.callback_frames
        );
        if index > 0 {
            latencies.push(latency);
        }
    }
    assert_eq!(service.diagnostics()[WAV_SERVICE_ID]["played"], 17);
    assert!(service.diagnostics()[WAV_SERVICE_ID]["output_error"].is_null());
    assert!(
        latencies.iter().all(|ms| (0. ..=50.).contains(ms)),
        "warm output budget 50 ms: {latencies:?}"
    );
    service.stop();
    thread::sleep(Duration::from_millis(180));
    while rx.try_recv().is_ok() {}
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    drop(stream);
    assert!(
        !stream_errors.fatal.load(Ordering::Relaxed),
        "Loopback capture reported a fatal stream error"
    );
    assert_eq!(
        stream_errors.overruns.load(Ordering::Relaxed),
        startup_overruns,
        "Loopback capture overran during the warm measurement"
    );
    if let Some(recording) = &mut recording {
        assert!(
            !recording.samples.lock().unwrap().truncated,
            "Loopback recording was truncated"
        );
        recording.save().expect("Save original loopback capture");
    }
}
