//! Dive 全双工语音循环：持续采集 → 回声门控 → 自适应能量 VAD → 后台转写。
//!
//! 任务执行与语音播报期间照常采集；检测到用户开口时立即发出 `SpeechOnset`
//! （上层据此停止播报、让麦克风听清人声，正在执行的任务继续），静音 250ms
//! 时提前发起一次试探转写（Early），结果携带 utterance ID 供白名单快动作
//! 使用；若用户继续说话则撤回（Retract）。静音 600ms 确认句子结束后才提交
//! （Commit），提交复用试探结果并保留同一 ID，便于去重。回声门控与 DeskDive
//! 的 `EchoGate` 一致。
//!
//! 采集与 VAD 在独立后台线程按 20ms 分片推进，不依赖 UI 定时器，也不阻塞
//! 麦克风读取；转写请求交给固定数量工作线程和有界队列（容量 8），不再为
//! 每句话新建线程。

use crate::audio_stream::PcmStream;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use wunder_desktop::NativeDesktop;

type Transcriber = Arc<dyn Fn(Vec<u8>) -> Result<String, String> + Send + Sync>;

const SAMPLE_RATE: u32 = 16_000;
/// VAD 以 20ms 为一块处理，与 DeskDive 的 `VoiceGate` 一致。
const BLOCK_SAMPLES: usize = (SAMPLE_RATE / 50) as usize;
/// 采集线程等待下一片音频的最长时间；同时用于轮询转写结果。
const BLOCK_WAIT: Duration = Duration::from_millis(20);
/// 开口前的预录音频，避免吞掉句首。
const PRE_ROLL_SAMPLES: usize = SAMPLE_RATE as usize * 300 / 1000;
const MAX_SEGMENT_SAMPLES: usize = SAMPLE_RATE as usize * 30;
/// 静音 600ms 视为一句话结束（Commit）。
const SILENCE_SAMPLES: usize = SAMPLE_RATE as usize * 600 / 1000;
/// 静音 250ms 提前试探转写（Early），用户继续说话时撤回。
const EARLY_SAMPLES: usize = SAMPLE_RATE as usize * 250 / 1000;
/// 至少 100ms 有效语音才开始一句话并发出开口事件。
const MIN_SPEECH_SAMPLES: usize = SAMPLE_RATE as usize * 100 / 1000;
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
/// 固定工作线程数：限制并发转写请求，避免慢 ASR 时线程无限增长。
const TRANSCRIPTION_WORKERS: usize = 2;
/// 等待执行的转写任务上限（按语音段计数，不按 PCM 分片）。
const MAX_QUEUED_TRANSCRIPTIONS: usize = 8;
/// UI 未及时取走的事件上限，防止异常情况下无限堆积。
const MAX_PENDING_EVENTS: usize = 64;
/// 采集设备刚打开时的启动冲击/直流衰减不是人声，丢弃开头 200ms 再进 VAD。
const DEVICE_WARMUP_SAMPLES: usize = SAMPLE_RATE as usize * 200 / 1000;

#[derive(Debug)]
pub enum DuplexEvent {
    SpeechOnset,
    Stage {
        id: Option<u64>,
        stage: &'static str,
        detail: String,
    },
    EarlyText {
        id: u64,
        text: String,
    },
    Text {
        id: u64,
        text: String,
    },
    Error(String),
}

#[derive(Debug, PartialEq)]
enum SegmentEvent {
    SpeechOnset,
    /// 静音 250ms 后的试探转写；只预热，不向上层交付文字。
    Early(Vec<i16>),
    /// 试探后用户又继续说话，撤回试探请求与结果。
    Retract,
    /// 静音 600ms 确认一句话结束。
    Commit(Vec<i16>),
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
    /// 已发出 Early，尚未 Commit/Retract。
    speculative: bool,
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
            speculative: false,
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
    let energy: f64 = signal.iter().map(|&sample| f64::from(sample).powi(2)).sum();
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
        self.speculative = false;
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
            self.speculative = false;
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
            if !self.overflow && !self.onset_emitted && self.voiced >= MIN_SPEECH_SAMPLES {
                self.onset_emitted = true;
                events.push(SegmentEvent::SpeechOnset);
            }
            if self.speculative {
                // 250ms 静音后用户又继续说话：撤回提前试探的转写。
                events.push(SegmentEvent::Retract);
                self.speculative = false;
            }
        }
        let pause = self.quiet >= SILENCE_SAMPLES;
        let full = !self.overflow && self.active.len() >= MAX_SEGMENT_SAMPLES;
        if pause || full {
            if pause {
                if !self.overflow {
                    // 保留最后 100ms 作为下一句的预录，避免停顿后紧接着开口丢字。
                    let keep = self
                        .quiet
                        .min(SAMPLE_RATE as usize / 10)
                        .min(self.active.len());
                    if keep > 0 {
                        self.preroll.clear();
                        let start = self.active.len() - keep;
                        self.preroll.extend(self.active[start..].iter().copied());
                        self.trim_preroll();
                    }
                    let voiced = self.voiced;
                    let quiet = self.quiet;
                    if voiced >= MIN_SPEECH_SAMPLES && self.active.len() > quiet {
                        let pcm = std::mem::take(&mut self.active);
                        events.push(SegmentEvent::Commit(pcm));
                    } else if self.speculative {
                        events.push(SegmentEvent::Retract);
                    }
                } else if self.speculative {
                    events.push(SegmentEvent::Retract);
                }
                self.reset_tracking();
            } else {
                // 超过单段上限：丢弃该段并一直吞到下一次停顿，避免把尾部
                // 残留当成一条新指令提交。
                if self.speculative {
                    events.push(SegmentEvent::Retract);
                }
                self.speculative = false;
                self.overflow = true;
                self.active.clear();
            }
            return events;
        }
        if !self.speculative
            && !self.overflow
            && self.quiet >= EARLY_SAMPLES
            && self.voiced >= MIN_SPEECH_SAMPLES
            && self.active.len() > self.quiet
        {
            self.speculative = true;
            events.push(SegmentEvent::Early(self.active.clone()));
        }
        events
    }

    fn push(&mut self, samples: &[i16]) -> Vec<SegmentEvent> {
        let mut events = Vec::new();
        self.tail.extend_from_slice(samples);
        let mut consumed = 0;
        while self.tail.len() - consumed >= BLOCK_SAMPLES {
            let block = self.tail[consumed..consumed + BLOCK_SAMPLES].to_vec();
            events.extend(self.push_block(&block));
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

struct TranscriptionJob {
    id: u64,
    wav: Vec<u8>,
    speculative: bool,
}

struct JobQueue {
    jobs: VecDeque<TranscriptionJob>,
    closed: bool,
}

struct JobResult {
    id: u64,
    result: Result<String, String>,
}

struct SubmitOutcome {
    accepted: bool,
}

/// 固定数量工作线程 + 有界任务队列的转写执行器；替代每句话 `thread::spawn`。
struct TranscriptionPool {
    shared: Arc<(Mutex<JobQueue>, Condvar)>,
    result_tx: Sender<JobResult>,
    result_rx: Receiver<JobResult>,
}

impl TranscriptionPool {
    fn new(transcribe: Transcriber) -> Self {
        let (result_tx, result_rx) = channel();
        let shared = Arc::new((
            Mutex::new(JobQueue {
                jobs: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        ));
        for _ in 0..TRANSCRIPTION_WORKERS {
            let shared = Arc::clone(&shared);
            let transcribe = Arc::clone(&transcribe);
            let result_tx = result_tx.clone();
            std::thread::spawn(move || {
                let (lock, ready) = &*shared;
                loop {
                    let job = {
                        let mut queue = lock.lock().unwrap_or_else(|poison| poison.into_inner());
                        loop {
                            if let Some(job) = queue.jobs.pop_front() {
                                break Some(job);
                            }
                            if queue.closed {
                                break None;
                            }
                            queue = ready
                                .wait(queue)
                                .unwrap_or_else(|poison| poison.into_inner());
                        }
                    };
                    let Some(job) = job else { break };
                    let result = transcribe(job.wav);
                    if result_tx.send(JobResult { id: job.id, result }).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            shared,
            result_tx,
            result_rx,
        }
    }

    fn submit(&self, id: u64, wav: Vec<u8>, speculative: bool) -> SubmitOutcome {
        let (lock, ready) = &*self.shared;
        let mut queue = lock.lock().unwrap_or_else(|poison| poison.into_inner());
        if queue.closed {
            return SubmitOutcome { accepted: false };
        }
        if queue.jobs.len() >= MAX_QUEUED_TRANSCRIPTIONS {
            if speculative {
                return SubmitOutcome { accepted: false };
            }
            // 已确认提交的语音优先：先淘汰最旧的试探任务，再不行淘汰最旧任务。
            let position = queue
                .jobs
                .iter()
                .position(|job| job.speculative)
                .or_else(|| if queue.jobs.is_empty() { None } else { Some(0) });
            if let Some(position) = position {
                let job = queue
                    .jobs
                    .remove(position)
                    .expect("position came from the queue");
                let _ = self.result_tx.send(JobResult {
                    id: job.id,
                    result: Err("语音识别队列已满，请稍后重试".to_string()),
                });
            }
        }
        queue.jobs.push_back(TranscriptionJob {
            id,
            wav,
            speculative,
        });
        ready.notify_one();
        SubmitOutcome { accepted: true }
    }

    /// 撤回尚未开始的试探任务；已在执行的请求由上层按修订号丢弃结果。
    fn cancel(&self, id: u64) {
        let (lock, _) = &*self.shared;
        let mut queue = lock.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(position) = queue.jobs.iter().position(|job| job.id == id) {
            queue.jobs.remove(position);
        }
    }

    fn try_result(&self) -> Option<JobResult> {
        self.result_rx.try_recv().ok()
    }
}

impl Drop for TranscriptionPool {
    fn drop(&mut self) {
        let (lock, ready) = &*self.shared;
        if let Ok(mut queue) = lock.lock() {
            queue.closed = true;
            queue.jobs.clear();
        }
        ready.notify_all();
    }
}

enum Capture {
    Stream(PcmStream),
    #[cfg(test)]
    Channel {
        rx: Receiver<Result<Vec<i16>, String>>,
        stop: Arc<AtomicBool>,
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

    fn recv_timeout(&self, timeout: Duration) -> Option<Result<Vec<i16>, String>> {
        match self {
            Self::Stream(stream) => stream.recv_timeout(timeout),
            #[cfg(test)]
            Self::Channel { rx, .. } => rx.recv_timeout(timeout).ok(),
        }
    }

    fn stop(&mut self) {
        match self {
            Self::Stream(stream) => stream.stop(),
            #[cfg(test)]
            Self::Channel { stop, .. } => {
                stop.store(true, Ordering::Release);
            }
        }
    }

    fn is_alive(&self) -> bool {
        match self {
            Self::Stream(stream) => stream.is_alive(),
            #[cfg(test)]
            Self::Channel { stop, .. } => !stop.load(Ordering::Acquire),
        }
    }

    fn is_device(&self) -> bool {
        match self {
            Self::Stream(_) => true,
            #[cfg(test)]
            Self::Channel { .. } => false,
        }
    }
}

struct SharedState {
    playback: Mutex<Option<(bool, f32)>>,
    muted: AtomicBool,
    level: AtomicU32,
    events: Mutex<VecDeque<DuplexEvent>>,
    alive: AtomicBool,
    shutdown: AtomicBool,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            playback: Mutex::new(None),
            muted: AtomicBool::new(false),
            level: AtomicU32::new(0),
            events: Mutex::new(VecDeque::new()),
            alive: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
        }
    }
}

impl SharedState {
    fn push_event(&self, event: DuplexEvent) {
        let mut events = self
            .events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if events.len() >= MAX_PENDING_EVENTS {
            events.pop_front();
        }
        events.push_back(event);
    }

    fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    fn set_level(&self, level: f32) {
        self.level.store(level.to_bits(), Ordering::Relaxed);
    }
}

enum SpecState {
    Pending,
    Ready(String),
    Failed,
}

struct ActiveSpeculation {
    id: u64,
    state: SpecState,
}

struct PendingCommit {
    /// 结果已经到达，按修订号顺序交付。
    ready: Option<Result<String, String>>,
    /// 试探请求失败时，用完整句子音频重试一次。
    retry_wav: Option<Vec<u8>>,
}

/// 推进 VAD 与转写状态的后台运行时。
struct VoiceRuntime {
    shared: Arc<SharedState>,
    stream: Capture,
    pool: TranscriptionPool,
    segmenter: Segmenter,
    echo: EchoGate,
    active: Option<ActiveSpeculation>,
    pending: BTreeMap<u64, PendingCommit>,
    next_id: u64,
    level: f32,
    warmup_remaining: usize,
}

impl VoiceRuntime {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn begin_speculation(&mut self, samples: Vec<i16>) {
        self.retract_speculation();
        let id = self.next_id();
        let wav = samples_to_wav(&samples);
        let audio_bytes = wav.len();
        let outcome = self.pool.submit(id, wav, true);
        self.shared.push_event(DuplexEvent::Stage {
            id: Some(id),
            stage: "speculative_submit",
            detail: format!("accepted={} audio_bytes={audio_bytes}", outcome.accepted),
        });
        let state = if outcome.accepted {
            SpecState::Pending
        } else {
            SpecState::Failed
        };
        self.active = Some(ActiveSpeculation { id, state });
    }

    fn retract_speculation(&mut self) {
        if let Some(active) = self.active.take() {
            self.pool.cancel(active.id);
            self.shared.push_event(DuplexEvent::Stage {
                id: Some(active.id),
                stage: "speculative_retracted",
                detail: String::new(),
            });
        }
    }

    fn submit_commit(&mut self, id: u64, wav: Vec<u8>) {
        let audio_bytes = wav.len();
        let outcome = self.pool.submit(id, wav, false);
        self.shared.push_event(DuplexEvent::Stage {
            id: Some(id),
            stage: "commit_submit",
            detail: format!("accepted={} audio_bytes={audio_bytes}", outcome.accepted),
        });
        if !outcome.accepted {
            if let Some(entry) = self.pending.get_mut(&id) {
                entry.ready = Some(Err("语音识别队列已满，请稍后重试".to_string()));
            }
        }
    }

    fn commit_utterance(&mut self, samples: Vec<i16>, events: &mut Vec<DuplexEvent>) {
        let wav = samples_to_wav(&samples);
        if let Some(active) = self.active.take() {
            match active.state {
                SpecState::Ready(text) => {
                    self.pending.insert(
                        active.id,
                        PendingCommit {
                            ready: Some(Ok(text)),
                            retry_wav: None,
                        },
                    );
                }
                SpecState::Pending => {
                    // 复用仍在进行的试探请求；失败时才用完整句子的音频重试。
                    self.pending.insert(
                        active.id,
                        PendingCommit {
                            ready: None,
                            retry_wav: Some(wav),
                        },
                    );
                }
                SpecState::Failed => {
                    self.pending.insert(
                        active.id,
                        PendingCommit {
                            ready: None,
                            retry_wav: None,
                        },
                    );
                    self.submit_commit(active.id, wav);
                }
            }
        } else {
            let id = self.next_id();
            self.pending.insert(
                id,
                PendingCommit {
                    ready: None,
                    retry_wav: None,
                },
            );
            self.submit_commit(id, wav);
        }
        self.flush_pending(events);
    }

    fn handle_result(&mut self, result: JobResult, events: &mut Vec<DuplexEvent>) {
        self.shared.push_event(DuplexEvent::Stage {
            id: Some(result.id),
            stage: "transcription_result",
            detail: match &result.result {
                Ok(text) => format!("ok=true text_chars={}", text.chars().count()),
                Err(error) => format!("ok=false error={error}"),
            },
        });
        if let Some(active) = self.active.as_mut() {
            if active.id == result.id && matches!(active.state, SpecState::Pending) {
                active.state = match result.result {
                    Ok(text) => {
                        if !text.trim().is_empty() {
                            events.push(DuplexEvent::EarlyText {
                                id: result.id,
                                text: text.clone(),
                            });
                        }
                        SpecState::Ready(text)
                    }
                    Err(_) => SpecState::Failed,
                };
                return;
            }
        }
        let Some(entry) = self.pending.get_mut(&result.id) else {
            return;
        };
        if entry.ready.is_some() {
            return;
        }
        match result.result {
            Ok(text) => entry.result_or_store_ok(text),
            Err(error) => {
                if let Some(wav) = entry.retry_wav.take() {
                    let outcome = self.pool.submit(result.id, wav, false);
                    self.shared.push_event(DuplexEvent::Stage {
                        id: Some(result.id),
                        stage: "commit_retry",
                        detail: format!("accepted={}", outcome.accepted),
                    });
                    if !outcome.accepted {
                        entry.ready = Some(Err("语音识别队列已满，请稍后重试".to_string()));
                    }
                } else {
                    entry.ready = Some(Err(error));
                }
            }
        }
    }

    fn flush_pending(&mut self, events: &mut Vec<DuplexEvent>) {
        loop {
            let Some((&id, entry)) = self.pending.iter().next() else {
                break;
            };
            if entry.ready.is_none() {
                break;
            }
            let entry = self
                .pending
                .remove(&id)
                .expect("first_key_value returned this id");
            match entry.ready.expect("checked ready above") {
                Ok(text) if !text.trim().is_empty() => events.push(DuplexEvent::Text { id, text }),
                Ok(_) => {}
                Err(error) => events.push(DuplexEvent::Error(error)),
            }
        }
    }

    fn run(mut self) {
        let shared = Arc::clone(&self.shared);
        loop {
            if shared.shutdown.load(Ordering::Acquire) {
                break;
            }
            let mut events = Vec::new();
            while let Some(result) = self.pool.try_result() {
                self.handle_result(result, &mut events);
            }
            self.flush_pending(&mut events);

            let received = self.stream.recv_timeout(BLOCK_WAIT);
            let muted = shared.muted.load(Ordering::Acquire);
            if muted {
                self.segmenter.reset_segment();
                self.retract_speculation();
                while self.stream.try_recv().is_some() {}
                self.level = 0.0;
                shared.set_level(0.0);
            } else {
                let now = Instant::now();
                let playback = *shared
                    .playback
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                self.echo.observe(playback, now);
                let mut peak = 0.0_f32;
                if let Some(chunk) = received {
                    match chunk {
                        Ok(samples) if self.warmup_remaining > 0 => {
                            self.warmup_remaining =
                                self.warmup_remaining.saturating_sub(samples.len());
                        }
                        Ok(samples) => {
                            let rms = chunk_rms(&samples);
                            if !self.echo.suppressed(rms, now) {
                                peak = peak.max(rms);
                                for event in self.segmenter.push(&samples) {
                                    match event {
                                        SegmentEvent::SpeechOnset => {
                                            events.push(DuplexEvent::SpeechOnset);
                                        }
                                        SegmentEvent::Early(samples) => {
                                            self.begin_speculation(samples);
                                        }
                                        SegmentEvent::Retract => self.retract_speculation(),
                                        SegmentEvent::Commit(samples) => {
                                            self.commit_utterance(samples, &mut events);
                                        }
                                    }
                                }
                            }
                        }
                        Err(error) => events.push(DuplexEvent::Error(error)),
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
                shared.set_level(self.level);
            }

            while let Some(result) = self.pool.try_result() {
                self.handle_result(result, &mut events);
            }
            self.flush_pending(&mut events);
            for event in events {
                shared.push_event(event);
            }
            if !self.stream.is_alive() {
                break;
            }
        }
        self.stream.stop();
        shared.alive.store(false, Ordering::Release);
    }
}

impl PendingCommit {
    fn result_or_store_ok(&mut self, text: String) {
        self.ready = Some(Ok(text));
    }
}

pub struct DuplexVoice {
    shared: Arc<SharedState>,
    _worker: Option<JoinHandle<()>>,
}

impl DuplexVoice {
    pub fn start(api: Arc<NativeDesktop>) -> Result<Self, String> {
        let stream = Capture::Stream(PcmStream::start());
        let transcribe: Transcriber = Arc::new(move |wav| {
            api.transcribe_audio("wunder-voice.wav".to_string(), "audio/wav".to_string(), wav)
                .map_err(|error| error.to_string())
        });
        Ok(Self::spawn(stream, transcribe))
    }

    fn spawn(stream: Capture, transcribe: Transcriber) -> Self {
        let shared = Arc::new(SharedState::default());
        shared.alive.store(true, Ordering::Release);
        let warmup_remaining = if stream.is_device() {
            DEVICE_WARMUP_SAMPLES
        } else {
            0
        };
        let runtime = VoiceRuntime {
            shared: Arc::clone(&shared),
            stream,
            pool: TranscriptionPool::new(transcribe),
            segmenter: Segmenter::default(),
            echo: EchoGate::default(),
            active: None,
            pending: BTreeMap::new(),
            next_id: 0,
            level: 0.0,
            warmup_remaining,
        };
        let worker = std::thread::Builder::new()
            .name("dive-voice".to_string())
            .spawn(move || runtime.run())
            .ok();
        if worker.is_none() {
            shared.alive.store(false, Ordering::Release);
        }
        Self {
            shared,
            _worker: worker,
        }
    }

    pub fn stop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
    }

    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }

    /// 最近一次采集的归一化音量（0..1）。
    pub fn level(&self) -> f32 {
        self.shared.level()
    }

    /// 更新播放状态与静音标志，并取走后台线程产生的事件；不阻塞 UI。
    pub fn poll(&mut self, playback: Option<(bool, f32)>, muted: bool) -> Vec<DuplexEvent> {
        *self
            .shared
            .playback
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = playback;
        self.shared.muted.store(muted, Ordering::Release);
        if muted {
            self.shared.set_level(0.0);
        }
        let mut events = Vec::new();
        let mut queue = self
            .shared
            .events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        while let Some(event) = queue.pop_front() {
            events.push(event);
        }
        events
    }
}

impl Drop for DuplexVoice {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
    }
}

fn samples_to_wav(samples: &[i16]) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    crate::audio_recording::pcm_to_wav(&pcm, SAMPLE_RATE, 1, 16)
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
#[path = "voice_duplex_tests.rs"]
mod tests;
