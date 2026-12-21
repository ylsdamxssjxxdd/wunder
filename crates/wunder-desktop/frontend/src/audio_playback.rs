//! Dive 语音播报：解析 TTS 返回的 16-bit PCM WAV，并在后台线程播放。
//!
//! 播放按约 50ms 分片以维持回声门控电平并及时响应停止，但硬件侧必须连续供数：
//! Windows 用多缓冲预排队（始终保留数片待播缓冲区，绝不等上一片播完才提交下一片），
//! Linux ALSA 用阻塞写 + 充足缓冲延迟 + 自然结束时 drain 排出队列尾音。
//! 主动停止或语音打断时最多延迟一片；同时把每片的能量写入共享原子值，供全双工
//! 麦克风做回声门控。Windows 使用 WinMM waveOut，Linux 使用 ALSA `default` 播放设备。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

pub struct Playback {
    stop: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    handle: Option<JoinHandle<()>>,
}

impl Playback {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Acquire))
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.playing.store(false, Ordering::Release);
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}

struct WavPcm {
    sample_rate: u32,
    samples: Vec<i16>,
}

fn parse_wav(bytes: &[u8]) -> Result<WavPcm, String> {
    if bytes.len() < 44 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("不是有效的 WAV 音频".to_string());
    }
    let mut sample_rate = 0u32;
    let mut channels = 0u16;
    let mut bits = 0u16;
    let mut format = 0u16;
    let mut data: Option<&[u8]> = None;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let start = offset + 8;
        let end = start.saturating_add(size).min(bytes.len());
        if id == b"fmt " && end - start >= 16 {
            format = u16::from_le_bytes([bytes[start], bytes[start + 1]]);
            channels = u16::from_le_bytes([bytes[start + 2], bytes[start + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[start + 4],
                bytes[start + 5],
                bytes[start + 6],
                bytes[start + 7],
            ]);
            bits = u16::from_le_bytes([bytes[start + 14], bytes[start + 15]]);
        } else if id == b"data" {
            data = Some(&bytes[start..end]);
            break;
        }
        offset = end.saturating_add(size & 1);
    }
    let data = data.ok_or_else(|| "WAV 缺少音频数据".to_string())?;
    if (format != 1 && format != 0xFFFE)
        || bits != 16
        || channels == 0
        || sample_rate < 8_000
        || sample_rate > 48_000
    {
        return Err(format!(
            "不支持的 WAV 格式（format={format}, bits={bits}, channels={channels}）"
        ));
    }
    let frame_bytes = 2usize * channels as usize;
    let frames = data.len() / frame_bytes;
    let mut samples = Vec::with_capacity(frames);
    for frame in 0..frames {
        let mut sum = 0i32;
        for channel in 0..channels as usize {
            let index = frame * frame_bytes + channel * 2;
            sum += i32::from(i16::from_le_bytes([data[index], data[index + 1]]));
        }
        samples.push((sum / i32::from(channels)) as i16);
    }
    if samples.is_empty() {
        return Err("WAV 音频为空".to_string());
    }
    Ok(WavPcm {
        sample_rate,
        samples,
    })
}

pub fn play_wav(bytes: Vec<u8>) -> Result<Playback, String> {
    let wav = parse_wav(&bytes)?;
    let stop = Arc::new(AtomicBool::new(false));
    let playing = Arc::new(AtomicBool::new(true));
    let level = Arc::new(AtomicU32::new(0f32.to_bits()));
    let stop_worker = Arc::clone(&stop);
    let playing_worker = Arc::clone(&playing);
    let level_worker = Arc::clone(&level);
    let handle = std::thread::spawn(move || {
        #[cfg(windows)]
        let result = play_windows(&wav, &stop_worker, &level_worker);
        #[cfg(target_os = "linux")]
        let result = play_linux(&wav, &stop_worker, &level_worker);
        #[cfg(not(any(windows, target_os = "linux")))]
        let result: Result<(), String> = Err("当前平台暂不支持音频播放".to_string());
        if let Err(error) = result {
            eprintln!("[dive] 语音播报失败：{error}");
        }
        playing_worker.store(false, Ordering::Release);
        level_worker.store(0f32.to_bits(), Ordering::Release);
    });
    Ok(Playback {
        stop,
        playing,
        level,
        handle: Some(handle),
    })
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

/// 分片时长对应的帧数（约 50ms）：兼顾回声门控电平刷新、停止响应与供数连续性。
fn chunk_frames_for_rate(sample_rate: u32) -> usize {
    (sample_rate / 20).max(1) as usize
}

#[cfg(windows)]
struct WaveSlot {
    bytes: Vec<u8>,
    header: windows_sys::Win32::Media::Audio::WAVEHDR,
    prepared: bool,
    chunk: usize,
}

/// 把一片 PCM 装入预分配缓冲区并提交给 waveOut。调用前该槽位必须已完成播放并
/// 取消准备；`bytes` 预留容量不小于整片字节数，提交后不再扩容，`lpData` 保持有效。
#[cfg(windows)]
fn submit_wave_chunk(
    slot: &mut WaveSlot,
    chunk_index: usize,
    samples: &[i16],
    chunk_frames: usize,
    wave: windows_sys::Win32::Media::Audio::HWAVEOUT,
    header_size: u32,
) -> Result<(), String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Media::{
        Audio::{waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite, WAVEHDR},
        MMSYSERR_NOERROR,
    };
    let start = chunk_index * chunk_frames;
    let end = (start + chunk_frames).min(samples.len());
    slot.bytes.clear();
    for sample in &samples[start..end] {
        slot.bytes.extend_from_slice(&sample.to_le_bytes());
    }
    slot.header = WAVEHDR {
        lpData: slot.bytes.as_mut_ptr(),
        dwBufferLength: slot.bytes.len() as u32,
        dwBytesRecorded: 0,
        dwUser: 0,
        dwFlags: 0,
        dwLoops: 0,
        lpNext: null_mut(),
        reserved: 0,
    };
    let prepared = unsafe { waveOutPrepareHeader(wave, &mut slot.header, header_size) };
    if prepared != MMSYSERR_NOERROR {
        return Err(format!("准备播放缓冲区失败（WinMM 错误 {prepared}）"));
    }
    slot.prepared = true;
    slot.chunk = chunk_index;
    let written = unsafe { waveOutWrite(wave, &mut slot.header, header_size) };
    if written != MMSYSERR_NOERROR {
        unsafe { waveOutUnprepareHeader(wave, &mut slot.header, header_size) };
        slot.prepared = false;
        return Err(format!("写入播放缓冲区失败（WinMM 错误 {written}）"));
    }
    Ok(())
}

#[cfg(windows)]
fn play_windows(
    wav: &WavPcm,
    stop: &Arc<AtomicBool>,
    level: &Arc<AtomicU32>,
) -> Result<(), String> {
    use std::collections::VecDeque;
    use std::ptr::null_mut;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Media::{
            Audio::{
                waveOutClose, waveOutOpen, waveOutReset, waveOutUnprepareHeader, CALLBACK_EVENT,
                WAVEFORMATEX, WAVE_FORMAT_PCM, WAVE_MAPPER, WHDR_DONE,
            },
            MMSYSERR_NOERROR,
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
    };

    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: wav.sample_rate,
        nAvgBytesPerSec: wav.sample_rate * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let event = unsafe { CreateEventW(null_mut(), 0, 0, std::ptr::null()) };
    if event == 0 {
        return Err("无法创建播放同步事件".to_string());
    }
    let mut wave: isize = 0;
    let open = unsafe {
        waveOutOpen(
            &mut wave,
            WAVE_MAPPER,
            &format,
            event as usize,
            0,
            CALLBACK_EVENT,
        )
    };
    if open != MMSYSERR_NOERROR {
        unsafe { CloseHandle(event) };
        return Err(format!("无法打开音频输出（WinMM 错误 {open}）"));
    }
    let header_size = std::mem::size_of::<windows_sys::Win32::Media::Audio::WAVEHDR>() as u32;
    let chunk_frames = chunk_frames_for_rate(wav.sample_rate);
    let chunk_count = wav.samples.len().div_ceil(chunk_frames).max(1);
    // 始终保留多片已提交缓冲区，波形在分片边界处无缝衔接；分片只用于门控电平和停止粒度。
    const QUEUE_DEPTH: usize = 4;
    let queue_depth = chunk_count.min(QUEUE_DEPTH);
    let mut slots: Vec<Box<WaveSlot>> = (0..queue_depth)
        .map(|_| {
            Box::new(WaveSlot {
                bytes: Vec::with_capacity(chunk_frames * 2),
                header: windows_sys::Win32::Media::Audio::WAVEHDR {
                    lpData: null_mut(),
                    dwBufferLength: 0,
                    dwBytesRecorded: 0,
                    dwUser: 0,
                    dwFlags: 0,
                    dwLoops: 0,
                    lpNext: null_mut(),
                    reserved: 0,
                },
                prepared: false,
                chunk: 0,
            })
        })
        .collect();
    let mut in_flight: VecDeque<usize> = VecDeque::with_capacity(queue_depth);
    let mut next_chunk = 0usize;
    let mut failed: Option<String> = None;
    for slot_id in 0..queue_depth {
        match submit_wave_chunk(
            &mut slots[slot_id],
            next_chunk,
            &wav.samples,
            chunk_frames,
            wave,
            header_size,
        ) {
            Ok(()) => {
                in_flight.push_back(slot_id);
                next_chunk += 1;
            }
            Err(error) => {
                failed = Some(error);
                break;
            }
        }
    }
    let expected_ms =
        (wav.samples.len() as u64 * 1000 / u64::from(wav.sample_rate)).saturating_add(10_000);
    let deadline = Instant::now() + Duration::from_millis(expected_ms);
    while failed.is_none() && !in_flight.is_empty() && !stop.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            failed = Some("音频播放超时".to_string());
            break;
        }
        if let Some(&front) = in_flight.front() {
            let start = slots[front].chunk * chunk_frames;
            let end = (start + chunk_frames).min(wav.samples.len());
            level.store(
                chunk_rms(&wav.samples[start..end]).to_bits(),
                Ordering::Release,
            );
        }
        let _ = unsafe { WaitForSingleObject(event, 10) };
        while let Some(&front) = in_flight.front() {
            if slots[front].header.dwFlags & WHDR_DONE == 0 {
                break;
            }
            {
                let slot = &mut slots[front];
                if slot.prepared {
                    unsafe { waveOutUnprepareHeader(wave, &mut slot.header, header_size) };
                    slot.prepared = false;
                }
            }
            in_flight.pop_front();
            if next_chunk < chunk_count {
                match submit_wave_chunk(
                    &mut slots[front],
                    next_chunk,
                    &wav.samples,
                    chunk_frames,
                    wave,
                    header_size,
                ) {
                    Ok(()) => {
                        in_flight.push_back(front);
                        next_chunk += 1;
                    }
                    Err(error) => {
                        failed = Some(error);
                        break;
                    }
                }
            }
        }
    }
    unsafe {
        waveOutReset(wave);
        for slot in slots.iter_mut() {
            if slot.prepared {
                waveOutUnprepareHeader(wave, &mut slot.header, header_size);
                slot.prepared = false;
            }
        }
        waveOutClose(wave);
        CloseHandle(event);
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(target_os = "linux")]
fn play_linux(wav: &WavPcm, stop: &Arc<AtomicBool>, level: &Arc<AtomicU32>) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::raw::{c_int, c_uint, c_void};

    #[repr(C)]
    struct SndPcm(std::ffi::c_void);
    type SndPcmUFrames = usize;
    type SndPcmSFrames = isize;
    const STREAM_PLAYBACK: c_int = 0;
    const ACCESS_INTERLEAVED: c_int = 3;
    const FORMAT_S16_LE: c_int = 2;
    #[link(name = "asound")]
    unsafe extern "C" {
        fn snd_pcm_open(
            handle: *mut *mut SndPcm,
            name: *const i8,
            stream: c_int,
            mode: c_int,
        ) -> c_int;
        fn snd_pcm_set_params(
            handle: *mut SndPcm,
            format: c_int,
            access: c_int,
            channels: c_uint,
            rate: c_uint,
            soft_resample: c_int,
            latency: c_uint,
        ) -> c_int;
        fn snd_pcm_writei(
            handle: *mut SndPcm,
            buffer: *const c_void,
            size: SndPcmUFrames,
        ) -> SndPcmSFrames;
        fn snd_pcm_recover(handle: *mut SndPcm, error: c_int, silent: c_int) -> c_int;
        fn snd_pcm_drain(handle: *mut SndPcm) -> c_int;
        fn snd_pcm_drop(handle: *mut SndPcm) -> c_int;
        fn snd_pcm_close(handle: *mut SndPcm) -> c_int;
    }
    let mut opened: Option<*mut SndPcm> = None;
    let mut last_error = -1;
    for device in crate::alsa_devices::candidates(false) {
        let Ok(name) = CString::new(device) else {
            continue;
        };
        let mut handle = std::ptr::null_mut();
        let result = unsafe { snd_pcm_open(&mut handle, name.as_ptr().cast(), STREAM_PLAYBACK, 0) };
        if result < 0 || handle.is_null() {
            last_error = result;
            continue;
        }
        let configured = unsafe {
            snd_pcm_set_params(
                handle,
                FORMAT_S16_LE,
                ACCESS_INTERLEAVED,
                1,
                wav.sample_rate,
                1,
                150_000,
            )
        };
        if configured < 0 {
            unsafe { snd_pcm_close(handle) };
            last_error = configured;
            continue;
        }
        opened = Some(handle);
        break;
    }
    let Some(handle) = opened else {
        return Err(format!("无法打开 ALSA 播放设备（错误 {last_error}）"));
    };
    let chunk_frames = chunk_frames_for_rate(wav.sample_rate);
    let mut failed: Option<String> = None;
    for chunk in wav.samples.chunks(chunk_frames) {
        if stop.load(Ordering::Acquire) {
            break;
        }
        level.store(chunk_rms(chunk).to_bits(), Ordering::Release);
        let mut offset = 0usize;
        while offset < chunk.len() && !stop.load(Ordering::Acquire) {
            let written = unsafe {
                snd_pcm_writei(
                    handle,
                    chunk[offset..].as_ptr() as *const c_void,
                    chunk.len() - offset,
                )
            };
            if written < 0 {
                let recovered = unsafe { snd_pcm_recover(handle, written as c_int, 1) };
                if recovered < 0 {
                    failed = Some(format!("ALSA 播放写入失败（错误 {recovered}）"));
                    break;
                }
                continue;
            }
            if written == 0 {
                // 阻塞写返回 0 时不空转，稍候再试。
                std::thread::sleep(std::time::Duration::from_millis(1));
                continue;
            }
            offset += written as usize;
        }
        if failed.is_some() {
            break;
        }
    }
    unsafe {
        // 自然播完要 drain 把已排队的尾音放完；只有主动停止/出错才立即丢弃。
        if stop.load(Ordering::Acquire) || failed.is_some() {
            snd_pcm_drop(handle);
        } else {
            snd_pcm_drain(handle);
        }
        snd_pcm_close(handle);
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{chunk_frames_for_rate, parse_wav};

    fn wav(samples: &[i16], rate: u32, channels: u16) -> Vec<u8> {
        let data_len = samples.len() * 2;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36u32 + data_len as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data_len as u32).to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    #[test]
    fn parses_mono_wav() {
        let parsed = parse_wav(&wav(&[1, -2, 3], 24_000, 1)).expect("wav");
        assert_eq!(parsed.sample_rate, 24_000);
        assert_eq!(parsed.samples, vec![1, -2, 3]);
    }

    #[test]
    fn downmixes_stereo_to_mono() {
        let parsed = parse_wav(&wav(&[100, 200, -100, -200], 16_000, 2)).expect("wav");
        assert_eq!(parsed.samples, vec![150, -150]);
    }

    #[test]
    fn skips_padded_metadata_chunks_before_data() {
        let base = wav(&[7, -8, 9], 24_000, 1);
        let mut with_list = Vec::new();
        with_list.extend_from_slice(&base[..36]);
        // 奇数长度的 LIST 块需要 1 字节填充，随后仍能正确定位 data。
        with_list.extend_from_slice(b"LIST");
        with_list.extend_from_slice(&3u32.to_le_bytes());
        with_list.extend_from_slice(b"abc\0");
        with_list.extend_from_slice(&base[36..]);
        let parsed = parse_wav(&with_list).expect("wav with LIST chunk");
        assert_eq!(parsed.sample_rate, 24_000);
        assert_eq!(parsed.samples, vec![7, -8, 9]);
    }

    #[test]
    fn chunks_are_about_fifty_milliseconds() {
        assert_eq!(chunk_frames_for_rate(24_000), 1_200);
        assert_eq!(chunk_frames_for_rate(16_000), 800);
        assert_eq!(chunk_frames_for_rate(8_000), 400);
    }

    #[test]
    fn rejects_non_wav_bytes() {
        assert!(parse_wav(b"not a wav file").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn alsa_playback_writes_every_sample_once() {
        use std::sync::atomic::{AtomicBool, AtomicU32};
        use std::sync::Arc;
        let dir =
            std::env::temp_dir().join(format!("wunder_audio_playback_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let out = dir.join("out.raw");
        let config = dir.join("asound.conf");
        std::fs::write(
            &config,
            format!(
                "pcm.!default {{\n    type file\n    slave.pcm \"null\"\n    file \"{}\"\n    format \"raw\"\n}}\npcm.null {{ type null }}\n",
                out.display()
            ),
        )
        .expect("write asound.conf");
        let previous = std::env::var_os("ALSA_CONFIG_PATH");
        std::env::set_var("ALSA_CONFIG_PATH", &config);
        let samples: Vec<i16> = (0..5_000i32)
            .map(|index| ((index * 37) % 20_000) as i16 - 10_000)
            .collect();
        let bytes = wav(&samples, 24_000, 1);
        let parsed = super::parse_wav(&bytes).expect("parse");
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(0));
        let result = super::play_linux(&parsed, &stop, &level);
        match previous {
            Some(value) => std::env::set_var("ALSA_CONFIG_PATH", value),
            None => std::env::remove_var("ALSA_CONFIG_PATH"),
        }
        result.expect("ALSA playback");
        let written = std::fs::read(&out).expect("read raw output");
        let mut expected = Vec::with_capacity(samples.len() * 2);
        for sample in &samples {
            expected.extend_from_slice(&sample.to_le_bytes());
        }
        assert_eq!(written, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a real playback device"]
    fn live_alsa_silent_wav_playback_finishes() {
        use std::sync::atomic::{AtomicBool, AtomicU32};
        use std::sync::Arc;
        let bytes = wav(&[0i16; 1_600], 16_000, 1);
        let parsed = super::parse_wav(&bytes).expect("parse");
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(0));
        super::play_linux(&parsed, &stop, &level).expect("ALSA playback");
    }
}
