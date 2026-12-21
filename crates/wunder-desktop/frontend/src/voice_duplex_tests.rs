//! voice_duplex 单元测试（从实现文件拆出，保持单文件精简）。

    use super::{
        Capture, DuplexEvent, DuplexVoice, EchoGate, MAX_QUEUED_TRANSCRIPTIONS, SegmentEvent,
        Segmenter, TRANSCRIPTION_WORKERS, TranscriptionPool, block_level, chunk_rms,
    };
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn chunk(amplitude: i16) -> Vec<i16> {
        vec![amplitude; 1_600]
    }

    fn rms_of(amplitude: i16) -> f32 {
        chunk_rms(&chunk(amplitude))
    }

    fn has_onset(events: &[DuplexEvent]) -> bool {
        events
            .iter()
            .any(|event| matches!(event, DuplexEvent::SpeechOnset))
    }

    fn texts(events: &[DuplexEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                DuplexEvent::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn voice_energy_separates_silence_from_speech() {
        assert_eq!(rms_of(0), 0.0);
        assert!(rms_of(500) > 320.0);
    }

    #[test]
    fn block_level_ignores_zero_padding() {
        let mut block = vec![0i16; 320];
        for sample in &mut block[..160] {
            *sample = 600;
        }
        let (level, padding) = block_level(&block);
        assert!((level - 600.0).abs() < 1.0);
        assert_eq!(padding, 160);
        assert_eq!(block_level(&[0i16; 320]), (0.0, 320));
    }

    #[test]
    fn onset_requires_sustained_speech_and_keeps_preroll() {
        let mut segmenter = Segmenter::default();
        assert!(segmenter.push(&chunk(0)).is_empty());
        // Quiet chunks are not speech.
        assert!(segmenter.push(&chunk(150)).is_empty());
        assert!(segmenter.push(&chunk(150)).is_empty());
        // 20ms loud blocks must be consecutive; 100ms voiced reaches the
        // minimum speech length and emits onset.
        assert_eq!(
            segmenter.push(&chunk(600)),
            vec![SegmentEvent::SpeechOnset]
        );
        assert!(segmenter.speaking);
        // Pre-roll audio is included at the start of the utterance.
        assert!(segmenter.active.len() >= 4_800);
    }

    #[test]
    fn lone_spike_amid_mic_noise_is_rejected() {
        let mut segmenter = Segmenter::default();
        for _ in 0..4 {
            assert!(segmenter.push(&chunk(220)).is_empty());
        }
        let mut spike = vec![0i16; 1_600];
        for sample in &mut spike[..320] {
            *sample = 900;
        }
        assert!(segmenter.push(&spike).is_empty());
        assert!(segmenter.push(&chunk(220)).is_empty());
        assert!(!segmenter.speaking);
    }

    #[test]
    fn early_speculation_retracts_when_speech_resumes_then_commits_once() {
        let mut segmenter = Segmenter::default();
        assert_eq!(
            segmenter.push(&chunk(600)),
            vec![SegmentEvent::SpeechOnset]
        );
        // 200ms silence keeps the utterance open without speculation.
        assert!(segmenter.push(&chunk(0)).is_empty());
        assert!(segmenter.push(&chunk(0)).is_empty());
        // 300ms silence triggers an early speculative transcription.
        let events = segmenter.push(&chunk(0));
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], SegmentEvent::Early(pcm) if pcm.len() >= 4_800));
        assert!(segmenter.speculative);
        // Resuming speech before the 600ms pause retracts the speculation.
        assert_eq!(segmenter.push(&chunk(600)), vec![SegmentEvent::Retract]);
        assert!(!segmenter.speculative);
        // Next pause: 300ms early again, then commit at 600ms.
        assert!(segmenter.push(&chunk(0)).is_empty());
        assert!(segmenter.push(&chunk(0)).is_empty());
        let events = segmenter.push(&chunk(0));
        assert!(matches!(
            events.as_slice(),
            [SegmentEvent::Early(_)]
        ));
        assert!(segmenter.push(&chunk(0)).is_empty());
        assert!(segmenter.push(&chunk(0)).is_empty());
        let events = segmenter.push(&chunk(0));
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], SegmentEvent::Commit(pcm) if pcm.len() >= 9_600));
        assert!(!segmenter.speaking);
        assert!(!segmenter.speculative);
        // Next silence does not emit again.
        assert!(segmenter.push(&chunk(0)).is_empty());
    }

    #[test]
    fn early_then_pause_commits_exactly_once() {
        let mut segmenter = Segmenter::default();
        assert_eq!(
            segmenter.push(&chunk(600)),
            vec![SegmentEvent::SpeechOnset]
        );
        for _ in 0..3 {
            let _ = segmenter.push(&chunk(0));
        }
        assert!(segmenter.speculative);
        // Remaining 300ms silence completes the 600ms pause.
        assert!(segmenter.push(&chunk(0)).is_empty());
        assert!(segmenter.push(&chunk(0)).is_empty());
        let events = segmenter.push(&chunk(0));
        assert!(matches!(events.as_slice(), [SegmentEvent::Commit(_)]));
        assert!(!segmenter.speculative);
        assert!(segmenter.push(&chunk(0)).is_empty());
    }

    #[test]
    fn oversized_segment_is_dropped_through_next_pause() {
        let mut segmenter = Segmenter::default();
        assert_eq!(
            segmenter.push(&chunk(600)),
            vec![SegmentEvent::SpeechOnset]
        );
        let mut emitted = false;
        for _ in 0..310 {
            for event in segmenter.push(&chunk(600)) {
                if matches!(event, SegmentEvent::Commit(_)) {
                    emitted = true;
                }
            }
        }
        assert!(segmenter.overflow);
        // Pause ends the overflow: oversized utterance is dropped, never sent.
        for _ in 0..6 {
            for event in segmenter.push(&chunk(0)) {
                if matches!(event, SegmentEvent::Commit(_)) {
                    emitted = true;
                }
            }
        }
        assert!(!emitted);
        assert!(!segmenter.speaking);
        // A fresh utterance works after the pause.
        assert_eq!(
            segmenter.push(&chunk(600)),
            vec![SegmentEvent::SpeechOnset]
        );
    }

    #[test]
    fn adaptive_floor_ignores_steady_background_noise() {
        let mut segmenter = Segmenter::default();
        for _ in 0..60 {
            assert!(segmenter.push(&chunk(200)).is_empty());
        }
        assert!(segmenter.floor > 180.0);
        let threshold = segmenter.onset_threshold();
        assert!(rms_of(400) <= threshold);
        for _ in 0..3 {
            assert!(segmenter.push(&chunk(400)).is_empty());
        }
    }

    #[test]
    fn echo_gate_blocks_playback_leak_and_allows_barge_in() {
        let mut gate = EchoGate::default();
        let t0 = Instant::now();
        gate.observe(Some((true, 1_000.0)), t0);
        // Playback energy leaks into the microphone: suppressed.
        assert!(gate.suppressed(500.0, t0 + Duration::from_millis(10)));
        // Near-end speech (>1.5x speaker) passes and holds the gate open.
        assert!(!gate.suppressed(1_600.0, t0 + Duration::from_millis(20)));
        gate.observe(Some((true, 1_000.0)), t0 + Duration::from_millis(300));
        assert!(!gate.suppressed(500.0, t0 + Duration::from_millis(320)));
        // After the 400ms hold expires and playback continues, echo is blocked again.
        gate.observe(Some((true, 1_000.0)), t0 + Duration::from_millis(740));
        assert!(gate.suppressed(500.0, t0 + Duration::from_millis(750)));
    }

    #[test]
    fn echo_gate_releases_after_playback_tail() {
        let mut gate = EchoGate::default();
        let t0 = Instant::now();
        gate.observe(Some((true, 1_000.0)), t0);
        assert!(gate.suppressed(100.0, t0 + Duration::from_millis(50)));
        // 150ms after the last audible playback the gate goes quiet.
        assert!(!gate.suppressed(100.0, t0 + Duration::from_millis(200)));
    }

    fn test_voice(
        transcribe: impl Fn(Vec<u8>) -> Result<String, String> + Send + Sync + 'static,
    ) -> (DuplexVoice, Sender<Result<Vec<i16>, String>>) {
        let (tx, rx) = channel();
        let capture = Capture::Channel {
            rx,
            stop: Arc::new(AtomicBool::new(false)),
        };
        let voice = DuplexVoice::spawn(capture, Arc::new(transcribe));
        (voice, tx)
    }

    fn drain_with(
        voice: &mut DuplexVoice,
        playback: Option<(bool, f32)>,
        muted: bool,
        duration: Duration,
    ) -> Vec<DuplexEvent> {
        let end = Instant::now() + duration;
        let mut all = Vec::new();
        loop {
            all.extend(voice.poll(playback, muted));
            if Instant::now() >= end {
                return all;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_with(
        voice: &mut DuplexVoice,
        playback: Option<(bool, f32)>,
        muted: bool,
        timeout: Duration,
        mut done: impl FnMut(&[DuplexEvent]) -> bool,
    ) -> Vec<DuplexEvent> {
        let end = Instant::now() + timeout;
        let mut all = Vec::new();
        loop {
            all.extend(voice.poll(playback, muted));
            if done(&all) || Instant::now() >= end {
                return all;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn early_speculation_is_reused_and_committed_after_silence() {
        let wavs = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let wavs_worker = Arc::clone(&wavs);
        let (mut voice, tx) = test_voice(move |wav| {
            wavs_worker.lock().unwrap().push(wav);
            Ok("打开设置页面".to_string())
        });
        tx.send(Ok(chunk(600))).unwrap();
        let events = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            has_onset(events)
        });
        assert!(has_onset(&events));

        // 300ms silence starts a speculative upload before the utterance ends.
        for _ in 0..3 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while wavs.lock().unwrap().is_empty() && Instant::now() < deadline {
            let _ = voice.poll(None, false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(wavs.lock().unwrap().len(), 1);
        // The final committed Text is not delivered before the utterance commits;
        // the speculative result uses a separate EarlyText event with the same id.
        let before_commit = drain_with(&mut voice, None, false, Duration::from_millis(80));
        assert!(texts(&before_commit).is_empty());
        let early_id = before_commit
            .iter()
            .find_map(|event| match event {
                DuplexEvent::EarlyText { id, text } if text == "打开设置页面" => Some(*id),
                _ => None,
            })
            .expect("early result is delivered with its utterance id");

        // Remaining 300ms silence commits the utterance and reuses the upload.
        for _ in 0..3 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        let events = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            !texts(events).is_empty()
        });
        assert_eq!(texts(&events), vec!["打开设置页面".to_string()]);
        assert!(events.iter().any(|event| matches!(
            event,
            DuplexEvent::Text { id, .. } if *id == early_id
        )));
        assert_eq!(wavs.lock().unwrap().len(), 1);
        assert_eq!(&wavs.lock().unwrap()[0][..4], b"RIFF");
    }

    #[test]
    fn retract_discards_early_result_and_commits_full_utterance() {
        let calls = Arc::new(Mutex::new(0usize));
        let calls_worker = Arc::clone(&calls);
        let (mut voice, tx) = test_voice(move |_| {
            let mut count = calls_worker.lock().unwrap();
            *count += 1;
            Ok("做这个".to_string())
        });
        tx.send(Ok(chunk(600))).unwrap();
        let _ = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            has_onset(events)
        });
        for _ in 0..3 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while *calls.lock().unwrap() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*calls.lock().unwrap(), 1);
        // Speech resumes before 600ms: the speculative result is retracted.
        tx.send(Ok(chunk(600))).unwrap();
        let retracted = drain_with(&mut voice, None, false, Duration::from_millis(100));
        assert!(texts(&retracted).is_empty());
        // Full utterance commits after 600ms silence with a fresh upload.
        for _ in 0..6 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        let events = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            !texts(events).is_empty()
        });
        assert_eq!(texts(&events), vec!["做这个".to_string()]);
        assert_eq!(*calls.lock().unwrap(), 2);
    }

    #[test]
    fn commit_reuses_in_flight_speculation_without_second_upload() {
        let (gate_tx, gate_rx) = channel::<()>();
        let gate_rx = Arc::new(Mutex::new(gate_rx));
        let calls = Arc::new(Mutex::new(0usize));
        let calls_worker = Arc::clone(&calls);
        let (mut voice, tx) = test_voice(move |_| {
            {
                let mut count = calls_worker.lock().unwrap();
                *count += 1;
            }
            let _ = gate_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(2));
            Ok("稍后完成".to_string())
        });
        tx.send(Ok(chunk(600))).unwrap();
        let _ = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            has_onset(events)
        });
        for _ in 0..3 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while *calls.lock().unwrap() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*calls.lock().unwrap(), 1);
        // Commit while the speculative upload is in flight: no second upload.
        for _ in 0..3 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        let waiting = drain_with(&mut voice, None, false, Duration::from_millis(80));
        assert!(texts(&waiting).is_empty());
        assert_eq!(*calls.lock().unwrap(), 1);
        gate_tx.send(()).unwrap();
        let events = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            !texts(events).is_empty()
        });
        assert_eq!(texts(&events), vec!["稍后完成".to_string()]);
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn transcription_queue_is_bounded_and_reports_eviction() {
        let release = Arc::new(AtomicBool::new(false));
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let release_worker = Arc::clone(&release);
        let started_worker = Arc::clone(&started);
        let pool = TranscriptionPool::new(Arc::new(move |_| {
            started_worker.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            while !release_worker.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok("x".to_string())
        }));
        assert!(pool.submit(1, vec![0u8; 4], false).accepted);
        assert!(pool.submit(2, vec![0u8; 4], false).accepted);
        let deadline = Instant::now() + Duration::from_secs(2);
        while started.load(std::sync::atomic::Ordering::SeqCst) < TRANSCRIPTION_WORKERS
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            started.load(std::sync::atomic::Ordering::SeqCst),
            TRANSCRIPTION_WORKERS
        );
        for id in 3..=(2 + MAX_QUEUED_TRANSCRIPTIONS as u64) {
            assert!(pool.submit(id, vec![0u8; 4], false).accepted);
        }
        // Queue is full: a committed job evicts the oldest queued job (3) and is
        // itself accepted; a speculative upload is rejected instead.
        assert!(pool.submit(99, vec![0u8; 4], false).accepted);
        let evicted = pool.try_result().expect("eviction reports an error result");
        assert_eq!(evicted.id, 3);
        assert!(evicted.result.is_err());
        assert!(!pool.submit(100, vec![0u8; 4], true).accepted);
        release.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[test]
    fn duplex_pipeline_emits_each_utterance_in_order() {
        let calls = Arc::new(Mutex::new(0usize));
        let calls_worker = Arc::clone(&calls);
        let (mut voice, tx) = test_voice(move |_| {
            let mut count = calls_worker.lock().unwrap();
            *count += 1;
            Ok(format!("第{}句", *count))
        });
        tx.send(Ok(chunk(600))).unwrap();
        for _ in 0..6 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        let events = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            !texts(events).is_empty()
        });
        assert_eq!(texts(&events), vec!["第1句".to_string()]);

        tx.send(Ok(chunk(600))).unwrap();
        for _ in 0..6 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        let events = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            !texts(events).is_empty()
        });
        assert_eq!(texts(&events), vec!["第2句".to_string()]);
    }

    #[test]
    fn duplex_pipeline_suppresses_echo_but_allows_barge_in() {
        let (mut voice, tx) = test_voice(|_| Ok("不应触发".to_string()));
        // Let the worker observe active playback before any leaked audio arrives.
        let _ = voice.poll(Some((true, 1_000.0)), false);
        std::thread::sleep(Duration::from_millis(50));
        for _ in 0..4 {
            tx.send(Ok(chunk(500))).unwrap();
        }
        // Playback RMS 1000: leaked audio at 500 is ignored.
        let leaked = drain_with(
            &mut voice,
            Some((true, 1_000.0)),
            false,
            Duration::from_millis(120),
        );
        assert!(!has_onset(&leaked));
        for _ in 0..3 {
            tx.send(Ok(chunk(2_000))).unwrap();
        }
        // Near-end voice at 2000 (>1.5x) breaks through and starts onset.
        let events = wait_with(
            &mut voice,
            Some((true, 1_000.0)),
            false,
            Duration::from_secs(2),
            |events| has_onset(events),
        );
        assert!(has_onset(&events));
    }

    #[test]
    fn muted_poll_discards_captured_audio() {
        let (mut voice, tx) = test_voice(|_| Ok("x".to_string()));
        let _ = voice.poll(None, true);
        // 让后台线程看到静音标志后再投递音频，避免测试机负载高时产生竞态。
        let muted_deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < muted_deadline {
            let _ = voice.poll(None, true);
            std::thread::sleep(Duration::from_millis(10));
        }
        for _ in 0..3 {
            tx.send(Ok(chunk(600))).unwrap();
        }
        let events = drain_with(&mut voice, None, true, Duration::from_millis(250));
        assert!(events.is_empty());
        assert_eq!(voice.level(), 0.0);
        // After unmuting a fresh 100ms of speech is required.
        tx.send(Ok(chunk(600))).unwrap();
        let events = wait_with(&mut voice, None, false, Duration::from_secs(2), |events| {
            has_onset(events)
        });
        assert!(has_onset(&events));
    }

    #[test]
    fn poll_level_tracks_capture_energy_and_clears_when_muted() {
        let (mut voice, tx) = test_voice(|_| Ok(String::new()));
        assert_eq!(voice.level(), 0.0);
        tx.send(Ok(chunk(1_200))).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while voice.level() <= 0.3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(voice.level() > 0.3);
        let loud = voice.level();
        tx.send(Ok(chunk(0))).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while voice.level() >= loud && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(voice.level() < loud);
        let _ = voice.poll(None, true);
        assert_eq!(voice.level(), 0.0);
    }
