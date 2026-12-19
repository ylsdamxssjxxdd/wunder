//! Dive 全双工语音循环：持续采集 → 回声门控 → 自适应能量 VAD → 后台转写。
//!
//! 任务执行与语音播报期间照常采集；检测到用户开口时立即发出 `SpeechOnset`
//! （上层据此停止播报、让麦克风听清人声，正在执行的任务继续），随后在
//! 静音结束时提交一段转写，作为补充指令排队到当前动作完成后执行。回声门控
//! 与 DeskDive 的 `EchoGate` 一致：播放期间只有明显高于扬声器能量的近端人声
//! 才放行，放行后再保持 400ms；VAD 使用自适应底噪，避免固定阈值在嘈杂环境
//! 失效。

use crate::audio_stream::PcmStream;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wunder_desktop::NativeDesktop;

type Transcriber = Arc<dyn Fn(Vec<u8>) -> Result<String, String> + Send + Sync>;

const SAMPLE_RATE: u32 = 16_000;
const MAX_SEGMENT_SAMPLES: usize = SAMPLE_RATE as usize * 15;
/// 持续 300ms 高能量才认定开口（对齐 DeskDive 的 4800 样本）。
const ONSET_MS: f32 = 300.0;
/// 静音 700ms 视为一句话结束。
const SILENCE_MS: f32 = 700.0;
/// 保留开口前 300ms 音频，避免吞掉句首。
const PREROLL_CHUNKS: usize = 3;
/// 自适应底噪范围与触发倍数（对齐 DeskDive）。
const MIN_FLOOR: f32 = 100.0;
const MAX_FLOOR: f32 = 360.0;
const FLOOR_RATIO: f32 = 2.8;
/// 播放结束后的尾音门控，避免硬件缓冲余音被当成人声。
const ECHO_TAIL_MS: u64 = 150;
/// 近端人声放行后的保持窗口。
const ECHO_HOLD_MS: u64 = 400;
/// 近端人声至少为扬声器 RMS 的 1.5 倍才放行。
const ECHO_GAIN: f32 = 1.5;

pub enum DuplexEvent {
    SpeechOnset,
    Text(String),
    Error(String),
}

#[derive(Debug, PartialEq)]
enum SegmentEvent {
    SpeechOnset,
    Utterance(Vec<i16>),
}

struct Segmenter {
    preroll: VecDeque<Vec<i16>>,
    active: Vec<i16>,
    speaking: bool,
    loud_ms: f32,
    silence_ms: f32,
    floor: f32,
}

impl Default for Segmenter {
    fn default() -> Self {
        Self {
            preroll: VecDeque::new(),
            active: Vec::new(),
            speaking: false,
            loud_ms: 0.0,
            silence_ms: 0.0,
            floor: MIN_FLOOR,
        }
    }
}

impl Segmenter {
    fn threshold(&self) -> f32 {
        self.floor * FLOOR_RATIO
    }

    fn reset_segment(&mut self) {
        self.preroll.clear();
        self.active.clear();
        self.speaking = false;
        self.loud_ms = 0.0;
        self.silence_ms = 0.0;
    }

    fn background(&mut self, rms: f32) {
        let alpha = if rms > self.floor { 0.08 } else { 0.12 };
        self.floor = (self.floor + alpha * (rms - self.floor)).clamp(MIN_FLOOR, MAX_FLOOR);
    }

    fn push(&mut self, samples: &[i16], rms: f32) -> Vec<SegmentEvent> {
        let ms = samples.len() as f32 * 1000.0 / SAMPLE_RATE as f32;
        let threshold = self.threshold();
        let mut events = Vec::new();
        if !self.speaking {
            self.preroll.push_back(samples.to_vec());
            while self.preroll.len() > PREROLL_CHUNKS {
                self.preroll.pop_front();
            }
            if rms >= threshold {
                self.loud_ms += ms;
                if self.loud_ms >= ONSET_MS {
                    self.speaking = true;
                    self.loud_ms = 0.0;
                    self.silence_ms = 0.0;
                    self.active.clear();
                    for chunk in self.preroll.drain(..) {
                        self.active.extend_from_slice(&chunk);
                    }
                    events.push(SegmentEvent::SpeechOnset);
                }
            } else {
                self.loud_ms = 0.0;
                self.background(rms);
            }
            return events;
        }
        self.active.extend_from_slice(samples);
        if rms >= threshold {
            self.silence_ms = 0.0;
        } else {
            self.silence_ms += ms;
        }
        if self.silence_ms >= SILENCE_MS || self.active.len() >= MAX_SEGMENT_SAMPLES {
            let pcm = std::mem::take(&mut self.active);
            self.reset_segment();
            if !pcm.is_empty() {
                events.push(SegmentEvent::Utterance(pcm));
            }
        }
        events
    }
}

/// 与 DeskDive `EchoGate` 同构的播放回声门控。
#[derive(Default)]
struct EchoGate {
    speaker: f32,
    last_audible: Option<Instant>,
    voice_until: Option<Instant>,
}

impl EchoGate {
    fn observe(&mut self, playback: Option<(bool, f32)>, now: Instant) {
        if let Some((true, level)) = playback {
            if level >= 1.0 {
                self.speaker = level;
                self.last_audible = Some(now);
            }
        }
    }

    fn suppressed(&mut self, rms: f32, now: Instant) -> bool {
        let active = self
            .last_audible
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(ECHO_TAIL_MS));
        if !active {
            self.speaker = 0.0;
            return false;
        }
        if rms > self.speaker.max(1.0) * ECHO_GAIN {
            self.voice_until = Some(now + Duration::from_millis(ECHO_HOLD_MS));
            return false;
        }
        if self.voice_until.is_some_and(|until| now < until) {
            return false;
        }
        true
    }
}

enum Capture {
    Stream(PcmStream),
    #[cfg(test)]
    Channel {
        rx: Receiver<Result<Vec<i16>, String>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
    },
}

impl Capture {
    fn try_recv(&self) -> Option<Result<Vec<i16>, String>> {
        match self {
            Self::Stream(stream) => stream.try_recv(),
            #[cfg(test)]
            Self::Channel { rx, .. } => rx.try_recv().ok(),
        }
    }

    fn stop(&mut self) {
        match self {
            Self::Stream(stream) => stream.stop(),
            #[cfg(test)]
            Self::Channel { stop, .. } => {
                stop.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }

    fn is_alive(&self) -> bool {
        match self {
            Self::Stream(stream) => stream.is_alive(),
            #[cfg(test)]
            Self::Channel { .. } => true,
        }
    }
}

pub struct DuplexVoice {
    stream: Capture,
    tx_result: Sender<(u64, Result<String, String>)>,
    rx_result: Receiver<(u64, Result<String, String>)>,
    transcribe: Transcriber,
    segmenter: Segmenter,
    echo: EchoGate,
    request_seq: u64,
    /// 已向上层交付的最大请求序号。乱序返回的旧转写直接丢弃，但先到的
    /// 较早请求仍会正常交付——之前按“最新请求”过滤时，连续两段语音会让
    /// 前一句的结果被静默吞掉。
    last_emitted: u64,
}

impl DuplexVoice {
    pub fn start(api: Arc<NativeDesktop>) -> Result<Self, String> {
        let stream = Capture::Stream(PcmStream::start()?);
        let (tx_result, rx_result) = channel();
        let transcribe: Transcriber = Arc::new(move |wav| {
            api.transcribe_audio(
                "wunder-voice.wav".to_string(),
                "audio/wav".to_string(),
                wav,
            )
            .map_err(|error| error.to_string())
        });
        Ok(Self {
            stream,
            tx_result,
            rx_result,
            transcribe,
            segmenter: Segmenter::default(),
            echo: EchoGate::default(),
            request_seq: 0,
            last_emitted: 0,
        })
    }

    pub fn stop(&mut self) {
        self.stream.stop();
    }

    pub fn is_alive(&self) -> bool {
        self.stream.is_alive()
    }

    pub fn poll(&mut self, playback: Option<(bool, f32)>, muted: bool) -> Vec<DuplexEvent> {
        let mut events = Vec::new();
        while let Ok((id, result)) = self.rx_result.try_recv() {
            // 乱序到达的旧转写丢弃，避免覆盖更新的指令；先到的较早请求
            // 仍然交付，不能因为后面又产生了新请求就把它静默吞掉。
            if id <= self.last_emitted {
                continue;
            }
            self.last_emitted = id;
            match result {
                Ok(text) if !text.trim().is_empty() => events.push(DuplexEvent::Text(text)),
                Ok(_) => {}
                Err(error) => events.push(DuplexEvent::Error(error)),
            }
        }
        let now = Instant::now();
        if muted {
            self.segmenter.reset_segment();
            while self.stream.try_recv().is_some() {}
            return events;
        }
        self.echo.observe(playback, now);
        loop {
            let Some(chunk) = self.stream.try_recv() else {
                break;
            };
            let samples = match chunk {
                Ok(samples) => samples,
                Err(error) => {
                    events.push(DuplexEvent::Error(error));
                    continue;
                }
            };
            let rms = chunk_rms(&samples);
            if self.echo.suppressed(rms, now) {
                continue;
            }
            for event in self.segmenter.push(&samples, rms) {
                match event {
                    SegmentEvent::SpeechOnset => events.push(DuplexEvent::SpeechOnset),
                    SegmentEvent::Utterance(samples) => self.spawn_transcription(samples),
                }
            }
        }
        events
    }

    fn spawn_transcription(&mut self, samples: Vec<i16>) {
        let mut pcm = Vec::with_capacity(samples.len() * 2);
        for sample in &samples {
            pcm.extend_from_slice(&sample.to_le_bytes());
        }
        let wav = crate::audio_recording::pcm_to_wav(&pcm, SAMPLE_RATE, 1, 16);
        self.request_seq += 1;
        let id = self.request_seq;
        let transcribe = Arc::clone(&self.transcribe);
        let tx = self.tx_result.clone();
        std::thread::spawn(move || {
            let result = transcribe(wav);
            let _ = tx.send((id, result));
        });
    }
}

fn chunk_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample).powi(2))
        .sum();
    (sum / samples.len() as f64).sqrt() as f32
}

#[cfg(test)]
mod tests {
    use super::{EchoGate, SegmentEvent, Segmenter, chunk_rms};
    use std::time::{Duration, Instant};

    fn chunk(amplitude: i16) -> Vec<i16> {
        vec![amplitude; 1_600]
    }

    fn rms_of(amplitude: i16) -> f32 {
        chunk_rms(&chunk(amplitude))
    }

    #[test]
    fn voice_energy_separates_silence_from_speech() {
        assert_eq!(rms_of(0), 0.0);
        assert!(rms_of(500) > 320.0);
    }

    #[test]
    fn onset_requires_sustained_speech_and_keeps_preroll() {
        let mut segmenter = Segmenter::default();
        assert!(segmenter.push(&chunk(0), 0.0).is_empty());
        // Quiet chunks are not speech.
        assert!(segmenter.push(&chunk(150), rms_of(150)).is_empty());
        assert!(segmenter.push(&chunk(150), rms_of(150)).is_empty());
        // 100ms, 200ms: not enough; 300ms triggers onset.
        assert!(segmenter.push(&chunk(600), rms_of(600)).is_empty());
        assert!(segmenter.push(&chunk(600), rms_of(600)).is_empty());
        assert_eq!(
            segmenter.push(&chunk(600), rms_of(600)),
            vec![SegmentEvent::SpeechOnset]
        );
        assert!(segmenter.speaking);
        // Pre-roll (up to 3 chunks) is included in the active utterance.
        assert_eq!(segmenter.active.len(), 3 * 1_600);
    }

    #[test]
    fn silence_commits_one_utterance_and_resets() {
        let mut segmenter = Segmenter::default();
        for _ in 0..3 {
            segmenter.push(&chunk(600), rms_of(600));
        }
        // 600ms silence keeps the utterance open.
        for _ in 0..6 {
            let events = segmenter.push(&chunk(0), 0.0);
            assert!(events.is_empty());
        }
        // 700ms silence commits exactly once.
        let events = segmenter.push(&chunk(0), 0.0);
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], SegmentEvent::Utterance(pcm) if pcm.len() >= 3 * 1_600));
        assert!(!segmenter.speaking);
        // Next silence does not emit again.
        assert!(segmenter.push(&chunk(0), 0.0).is_empty());
    }

    #[test]
    fn adaptive_floor_ignores_steady_background_noise() {
        let mut segmenter = Segmenter::default();
        for _ in 0..60 {
            assert!(segmenter.push(&chunk(200), rms_of(200)).is_empty());
        }
        assert!(segmenter.floor > 150.0);
        let threshold = segmenter.threshold();
        assert!(rms_of(400) < threshold);
        for _ in 0..3 {
            assert!(segmenter.push(&chunk(400), rms_of(400)).is_empty());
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

    use super::{Capture, DuplexEvent, DuplexVoice};
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Arc, Mutex};

    fn test_voice(
        transcribe: impl Fn(Vec<u8>) -> Result<String, String> + Send + Sync + 'static,
    ) -> (DuplexVoice, Sender<Result<Vec<i16>, String>>) {
        let (tx, rx) = channel();
        let (tx_result, rx_result) = channel();
        let voice = DuplexVoice {
            stream: Capture::Channel {
                rx,
                stop: Arc::new(AtomicBool::new(false)),
            },
            tx_result,
            rx_result,
            transcribe: Arc::new(transcribe),
            segmenter: Segmenter::default(),
            echo: EchoGate::default(),
            request_seq: 0,
            last_emitted: 0,
        };
        (voice, tx)
    }

    #[test]
    fn duplex_pipeline_emits_onset_then_transcript() {
        let wavs = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let wavs_for_worker = Arc::clone(&wavs);
        let (mut voice, tx) = test_voice(move |wav| {
            wavs_for_worker.lock().unwrap().push(wav);
            Ok("打开设置页面".to_string())
        });
        tx.send(Ok(chunk(0))).unwrap();
        tx.send(Ok(chunk(150))).unwrap();
        tx.send(Ok(chunk(150))).unwrap();
        assert!(voice.poll(None, false).is_empty());
        tx.send(Ok(chunk(600))).unwrap();
        tx.send(Ok(chunk(600))).unwrap();
        assert!(voice.poll(None, false).is_empty());
        tx.send(Ok(chunk(600))).unwrap();
        assert!(matches!(
            voice.poll(None, false).as_slice(),
            [DuplexEvent::SpeechOnset]
        ));
        for _ in 0..7 {
            tx.send(Ok(chunk(0))).unwrap();
        }
        assert!(voice.poll(None, false).is_empty());
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut text = None;
        while Instant::now() < deadline {
            for event in voice.poll(None, false) {
                if let DuplexEvent::Text(value) = event {
                    text = Some(value);
                }
            }
            if text.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(text.as_deref(), Some("打开设置页面"));
        let wavs = wavs.lock().unwrap();
        assert_eq!(wavs.len(), 1);
        assert_eq!(&wavs[0][..4], b"RIFF");
    }

    #[test]
    fn duplex_pipeline_emits_each_utterance_in_order() {
        let (mut voice, _tx) = test_voice(|_| Ok(String::new()));
        voice.request_seq = 2;
        let results = voice.tx_result.clone();
        results.send((1, Ok("第一句".to_string()))).unwrap();
        results.send((2, Ok("第二句".to_string()))).unwrap();
        let events = voice.poll(None, false);
        let texts: Vec<String> = events
            .into_iter()
            .filter_map(|event| match event {
                DuplexEvent::Text(text) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["第一句".to_string(), "第二句".to_string()]);
        // A stale or duplicated result is still dropped.
        results.send((2, Ok("第二句".to_string()))).unwrap();
        results.send((1, Ok("第一句".to_string()))).unwrap();
        assert!(voice.poll(None, false).is_empty());
    }

    #[test]
    fn duplex_pipeline_suppresses_echo_but_allows_barge_in() {
        let (mut voice, tx) = test_voice(|_| Ok("不应触发".to_string()));
        for _ in 0..4 {
            tx.send(Ok(chunk(500))).unwrap();
        }
        // Playback RMS 1000: leaked audio at 500 is ignored.
        assert!(voice.poll(Some((true, 1_000.0)), false).is_empty());
        for _ in 0..3 {
            tx.send(Ok(chunk(2_000))).unwrap();
        }
        // Near-end voice at 2000 (>1.5x) breaks through and starts onset.
        assert!(matches!(
            voice.poll(Some((true, 1_000.0)), false).as_slice(),
            [DuplexEvent::SpeechOnset]
        ));
    }

    #[test]
    fn muted_poll_discards_captured_audio() {
        let (mut voice, tx) = test_voice(|_| Ok("x".to_string()));
        for _ in 0..3 {
            tx.send(Ok(chunk(600))).unwrap();
        }
        assert!(voice.poll(None, true).is_empty());
        assert!(!voice.segmenter.speaking);
        // After unmuting a fresh 300ms of speech is required.
        for _ in 0..2 {
            tx.send(Ok(chunk(600))).unwrap();
        }
        assert!(voice.poll(None, false).is_empty());
        tx.send(Ok(chunk(600))).unwrap();
        assert!(matches!(
            voice.poll(None, false).as_slice(),
            [DuplexEvent::SpeechOnset]
        ));
    }
}
