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
/// VAD 以 20ms 为一块处理，与 DeskDive 的 `VoiceGate` 一致。
const BLOCK_SAMPLES: usize = (SAMPLE_RATE / 50) as usize;
/// 开口前的预录音频，避免吞掉句首。
const PRE_ROLL_SAMPLES: usize = SAMPLE_RATE as usize * 300 / 1000;
const MAX_SEGMENT_SAMPLES: usize = SAMPLE_RATE as usize * 30;
/// 静音 600ms 视为一句话结束。
const SILENCE_MS: usize = 600;
/// 至少 100ms 有效语音才开始一句话并发出开口事件。
const MIN_SPEECH_MS: usize = 100;
/// 自适应底噪范围（对齐 DeskDive）。
const MIN_FLOOR: f32 = 160.0;
const MAX_FLOOR: f32 = 512.0;
/// 开口阈值是底噪的 3 倍，静音/语音保持阈值是 2 倍。
const ONSET_RATIO: f32 = 3.0;
const QUIET_RATIO: f32 = 2.0;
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
    floor: f32,
    preroll: VecDeque<i16>,
    /// 未确认的第一块响声音频样本数；0 表示上一块不是响块。
    pending: usize,
    speaking: bool,
    onset_emitted: bool,
    /// 当前句子中超过静音阈值的有效（非零填充）样本数。
    voiced: usize,
    /// 句尾连续静音样本数（含零填充）。
    quiet: usize,
    active: Vec<i16>,
    /// 超过单段上限后丢弃，直到下一次停顿再恢复。
    overflow: bool,
    /// 跨采集块拼满 20ms VAD 块的残留样本。
    tail: Vec<i16>,
}

impl Default for Segmenter {
    fn default() -> Self {
        Self {
            floor: MIN_FLOOR,
            preroll: VecDeque::with_capacity(PRE_ROLL_SAMPLES),
            pending: 0,
            speaking: false,
            onset_emitted: false,
            voiced: 0,
            quiet: 0,
            active: Vec::new(),
            overflow: false,
            tail: Vec::new(),
        }
    }
}

/// 计算一块音频的 RMS 并返回尾部零填充样本数。去掉首尾零填充后再算 RMS，
/// 避免静音填充稀释真实电平；尾部零填充同时计入静音时长。
fn block_level(block: &[i16]) -> (f32, usize) {
    let Some(last) = block.iter().rposition(|&sample| sample != 0) else {
        return (0.0, block.len());
    };
    let first = block.iter().take_while(|&&sample| sample == 0).count();
    let signal = &block[first..=last];
    let energy: f64 = signal
        .iter()
        .map(|&sample| f64::from(sample).powi(2))
        .sum();
    let rms = (energy / signal.len() as f64).sqrt() as f32;
    (rms, block.len() - last - 1)
}

impl Segmenter {
    fn onset_threshold(&self) -> f32 {
        self.floor * ONSET_RATIO
    }

    fn quiet_threshold(&self) -> f32 {
        self.floor * QUIET_RATIO
    }

    fn reset_tracking(&mut self) {
        self.pending = 0;
        self.speaking = false;
        self.onset_emitted = false;
        self.voiced = 0;
        self.quiet = 0;
        self.active.clear();
        self.overflow = false;
    }

    fn reset_segment(&mut self) {
        self.preroll.clear();
        self.tail.clear();
        self.reset_tracking();
    }

    fn trim_preroll(&mut self) {
        if self.preroll.len() > PRE_ROLL_SAMPLES {
            let excess = self.preroll.len() - PRE_ROLL_SAMPLES;
            self.preroll.drain(..excess);
        }
    }

    /// 连续两块响亮才确认开口；冷启动/数字静音后的孤立短促声由后续的
    /// 全零块确认，夹在麦克风噪声里的单块尖峰直接拒绝。
    fn starts(&mut self, block: &[i16], level: f32) -> bool {
        let loud = level >= self.onset_threshold();
        let isolated = self.pending != 0 && self.pending == self.preroll.len();
        if (loud && self.pending != 0) || (level == 0.0 && isolated) {
            self.pending = 0;
            return true;
        }
        self.pending = if loud { block.len() } else { 0 };
        if !loud || level <= MAX_FLOOR {
            // 环境噪声快速抬升底噪，安静后缓慢回落。
            let alpha = if level > self.floor { 0.40 } else { 0.05 };
            self.floor = (self.floor + alpha * (level - self.floor)).clamp(MIN_FLOOR, MAX_FLOOR);
        }
        if level == 0.0 {
            self.preroll.clear();
        } else {
            self.preroll.extend(block.iter().copied());
            self.trim_preroll();
        }
        false
    }

    fn push_block(&mut self, block: &[i16]) -> Vec<SegmentEvent> {
        let (level, padding) = block_level(block);
        let mut events = Vec::new();
        if !self.speaking {
            let pending = self.pending;
            if !self.starts(block, level) {
                return events;
            }
            self.speaking = true;
            self.onset_emitted = false;
            self.overflow = false;
            self.voiced = pending;
            self.quiet = 0;
            self.active.clear();
            self.active.extend(self.preroll.drain(..));
        }
        if !self.overflow {
            self.active.extend_from_slice(block);
        }
        if level < self.quiet_threshold() {
            self.quiet += block.len();
        } else {
            self.voiced += block.len().saturating_sub(padding);
            self.quiet = padding;
            if !self.overflow && !self.onset_emitted && self.voiced >= MIN_SPEECH_MS * SAMPLE_RATE as usize / 1000 {
                self.onset_emitted = true;
                events.push(SegmentEvent::SpeechOnset);
            }
        }
        let pause = self.quiet >= SILENCE_MS * SAMPLE_RATE as usize / 1000;
        let full = !self.overflow && self.active.len() >= MAX_SEGMENT_SAMPLES;
        if pause || full {
            if pause {
                if !self.overflow {
                    // 保留最后 100ms 作为下一句的预录，避免停顿后紧接着开口丢字。
                    let keep = self.quiet.min(SAMPLE_RATE as usize / 10).min(self.active.len());
                    if keep > 0 {
                        self.preroll.clear();
                        let start = self.active.len() - keep;
                        self.preroll.extend(self.active[start..].iter().copied());
                        self.trim_preroll();
                    }
                    let voiced = self.voiced;
                    let quiet = self.quiet;
                    let pcm = std::mem::take(&mut self.active);
                    let min_speech = MIN_SPEECH_MS * SAMPLE_RATE as usize / 1000;
                    if voiced >= min_speech && pcm.len() > quiet {
                        events.push(SegmentEvent::Utterance(pcm));
                    }
                }
                self.reset_tracking();
            } else {
                // 超过单段上限：丢弃该段并一直吞到下一次停顿，避免把尾部
                // 残留当成一条新指令提交。
                self.overflow = true;
                self.active.clear();
            }
        }
        events
    }

    fn push(&mut self, samples: &[i16]) -> Vec<SegmentEvent> {
        let mut events = Vec::new();
        self.tail.extend_from_slice(samples);
        let mut consumed = 0;
        while self.tail.len() - consumed >= BLOCK_SAMPLES {
            let block = &self.tail[consumed..consumed + BLOCK_SAMPLES];
            events.extend(self.push_block(&block.to_vec()));
            consumed += BLOCK_SAMPLES;
        }
        if consumed > 0 {
            self.tail.drain(..consumed);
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
    /// 最近一次采集到的归一化音量（0..1），供输入条监听动画使用。
    level: f32,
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
            level: 0.0,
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

    /// 最近一次采集的归一化音量（0..1）。
    pub fn level(&self) -> f32 {
        self.level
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
            self.level = 0.0;
            return events;
        }
        self.echo.observe(playback, now);
        let mut peak = 0.0_f32;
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
            peak = peak.max(rms);
            for event in self.segmenter.push(&samples) {
                match event {
                    SegmentEvent::SpeechOnset => events.push(DuplexEvent::SpeechOnset),
                    SegmentEvent::Utterance(samples) => self.spawn_transcription(samples),
                }
            }
        }
        if peak > 0.0 {
            let target = (peak / 1_400.0).clamp(0.0, 1.0);
            self.level = self.level * 0.45 + target * 0.55;
        } else {
            self.level *= 0.82;
        }
        if self.level < 0.005 {
            self.level = 0.0;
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
    use super::{EchoGate, SegmentEvent, Segmenter, block_level, chunk_rms};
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
    fn silence_commits_one_utterance_and_resets() {
        let mut segmenter = Segmenter::default();
        assert_eq!(
            segmenter.push(&chunk(600)),
            vec![SegmentEvent::SpeechOnset]
        );
        // 500ms silence keeps the utterance open.
        for _ in 0..5 {
            assert!(segmenter.push(&chunk(0)).is_empty());
        }
        // 600ms silence commits exactly once.
        let events = segmenter.push(&chunk(0));
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], SegmentEvent::Utterance(pcm) if pcm.len() >= 1_600));
        assert!(!segmenter.speaking);
        // Next silence does not emit again.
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
                if matches!(event, SegmentEvent::Utterance(_)) {
                    emitted = true;
                }
            }
        }
        assert!(segmenter.overflow);
        // Pause ends the overflow: oversized utterance is dropped, never sent.
        for _ in 0..6 {
            for event in segmenter.push(&chunk(0)) {
                if matches!(event, SegmentEvent::Utterance(_)) {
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
            level: 0.0,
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
        assert!(matches!(
            voice.poll(None, false).as_slice(),
            [DuplexEvent::SpeechOnset]
        ));
        for _ in 0..6 {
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
        // After unmuting a fresh 100ms of speech is required.
        tx.send(Ok(chunk(600))).unwrap();
        assert!(matches!(
            voice.poll(None, false).as_slice(),
            [DuplexEvent::SpeechOnset]
        ));
    }

    #[test]
    fn poll_level_tracks_capture_energy_and_clears_when_muted() {
        let (mut voice, tx) = test_voice(|_| Ok(String::new()));
        assert_eq!(voice.level(), 0.0);
        tx.send(Ok(chunk(1_200))).unwrap();
        let _ = voice.poll(None, false);
        assert!(voice.level() > 0.3);
        let loud = voice.level();
        tx.send(Ok(chunk(0))).unwrap();
        let _ = voice.poll(None, false);
        assert!(voice.level() < loud);
        let _ = voice.poll(None, true);
        assert_eq!(voice.level(), 0.0);
    }
}
