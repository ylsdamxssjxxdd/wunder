//! Dive 语音播报：解析 TTS 返回的 16-bit PCM WAV，并在后台线程播放。
//!
//! 播放按约 100ms 分片，主动停止或语音打断时最多延迟一片；同时把每片的
//! 能量写入共享原子值，供全双工麦克风做回声门控。
//! Windows 使用 WinMM waveOut，Linux 使用 ALSA `default` 播放设备。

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

#[cfg(windows)]
fn play_windows(
    wav: &WavPcm,
    stop: &Arc<AtomicBool>,
    level: &Arc<AtomicU32>,
) -> Result<(), String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        Media::{
            Audio::{
                waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
                waveOutWrite, CALLBACK_EVENT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER,
                WHDR_DONE,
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
    let header_size = std::mem::size_of::<WAVEHDR>() as u32;
    let chunk_frames = (wav.sample_rate / 10).max(1) as usize;
    let mut failed: Option<String> = None;
    for chunk in wav.samples.chunks(chunk_frames) {
        if stop.load(Ordering::Acquire) {
            break;
        }
        level.store(chunk_rms(chunk).to_bits(), Ordering::Release);
        let mut bytes = Vec::with_capacity(chunk.len() * 2);
        for sample in chunk {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        let mut header = WAVEHDR {
            lpData: bytes.as_mut_ptr(),
            dwBufferLength: bytes.len() as u32,
            dwBytesRecorded: 0,
            dwUser: 0,
            dwFlags: 0,
            dwLoops: 0,
            lpNext: null_mut(),
            reserved: 0,
        };
        let prepared = unsafe { waveOutPrepareHeader(wave, &mut header, header_size) };
        if prepared != MMSYSERR_NOERROR {
            failed = Some(format!("准备播放缓冲区失败（WinMM 错误 {prepared}）"));
            break;
        }
        let written = unsafe { waveOutWrite(wave, &mut header, header_size) };
        if written != MMSYSERR_NOERROR {
            unsafe { waveOutUnprepareHeader(wave, &mut header, header_size) };
            failed = Some(format!("写入播放缓冲区失败（WinMM 错误 {written}）"));
            break;
        }
        let budget_ms = (chunk.len() as u64 * 1000 / u64::from(wav.sample_rate)) + 2_000;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(budget_ms);
        while unsafe { WaitForSingleObject(event, 20) } != WAIT_OBJECT_0 {
            if stop.load(Ordering::Acquire) || std::time::Instant::now() >= deadline {
                unsafe { waveOutReset(wave) };
                break;
            }
        }
        loop {
            if header.dwFlags & WHDR_DONE != 0
                || stop.load(Ordering::Acquire)
                || std::time::Instant::now() >= deadline
            {
                break;
            }
            if unsafe { WaitForSingleObject(event, 20) } == WAIT_OBJECT_0 {
                break;
            }
        }
        unsafe { waveOutUnprepareHeader(wave, &mut header, header_size) };
        if stop.load(Ordering::Acquire) {
            break;
        }
    }
    unsafe {
        waveOutReset(wave);
        waveOutClose(wave);
        CloseHandle(event);
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(target_os = "linux")]
fn play_linux(
    wav: &WavPcm,
    stop: &Arc<AtomicBool>,
    level: &Arc<AtomicU32>,
) -> Result<(), String> {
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
        fn snd_pcm_open(handle: *mut *mut SndPcm, name: *const i8, stream: c_int, mode: c_int) -> c_int;
        fn snd_pcm_set_params(
            handle: *mut SndPcm,
            format: c_int,
            access: c_int,
            channels: c_uint,
            rate: c_uint,
            soft_resample: c_int,
            latency: c_uint,
        ) -> c_int;
        fn snd_pcm_writei(handle: *mut SndPcm, buffer: *const c_void, size: SndPcmUFrames) -> SndPcmSFrames;
        fn snd_pcm_recover(handle: *mut SndPcm, error: c_int, silent: c_int) -> c_int;
        fn snd_pcm_drop(handle: *mut SndPcm) -> c_int;
        fn snd_pcm_close(handle: *mut SndPcm) -> c_int;
    }
    let mut opened: Option<*mut SndPcm> = None;
    let mut last_error = -1;
    for device in crate::alsa_devices::candidates(false) {
        let Ok(name) = CString::new(device) else { continue };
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
                50_000,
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
    let chunk_frames = (wav.sample_rate / 10).max(1) as usize;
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
            offset += written as usize;
        }
        if failed.is_some() {
            break;
        }
    }
    unsafe {
        snd_pcm_drop(handle);
        snd_pcm_close(handle);
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_wav;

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
    fn rejects_non_wav_bytes() {
        assert!(parse_wav(b"not a wav file").is_err());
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
