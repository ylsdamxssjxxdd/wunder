//! 持续麦克风采集：按 20ms 分片向调用方推送 16 kHz 单声道 i16 PCM，降低
//! 语音端点检测的采集延迟（与 20ms VAD 块对齐）。
//!
//! Windows 走 WinMM waveIn，Linux 走 ALSA `default` 捕获设备。与一次性录音
//! （`audio_recording.rs`）互补，这里用于 Dive 的全双工语音监听。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;

pub struct PcmStream {
    stop: Arc<AtomicBool>,
    rx: Receiver<Result<Vec<i16>, String>>,
    handle: Option<JoinHandle<()>>,
}

impl PcmStream {
    pub fn start() -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel::<Result<Vec<i16>, String>>(16);
        let (ready_tx, ready_rx) = sync_channel::<Result<(), String>>(1);
        let stop_worker = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            #[cfg(windows)]
            let result = capture_windows(stop_worker, tx, ready_tx);
            #[cfg(target_os = "linux")]
            let result = capture_linux(stop_worker, tx, ready_tx);
            #[cfg(not(any(windows, target_os = "linux")))]
            let result: Result<(), String> = {
                let _ = tx;
                let _ = ready_tx.send(Err("当前平台暂不支持持续录音".to_string()));
                Ok(())
            };
            let _ = result;
        });
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop,
                rx,
                handle: Some(handle),
            }),
            Ok(Err(error)) => {
                let _ = handle.join();
                Err(error)
            }
            Err(_) => Err("麦克风线程异常退出".to_string()),
        }
    }

    pub fn try_recv(&self) -> Option<Result<Vec<i16>, String>> {
        self.rx.try_recv().ok()
    }

    /// 阻塞等待下一片 PCM；超时或通道断开返回 `None`。
    pub fn recv_timeout(&self, timeout: std::time::Duration) -> Option<Result<Vec<i16>, String>> {
        self.rx.recv_timeout(timeout).ok()
    }

    pub fn is_alive(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PcmStream {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
fn capture_windows(
    stop: Arc<AtomicBool>,
    tx: SyncSender<Result<Vec<i16>, String>>,
    ready: std::sync::mpsc::SyncSender<Result<(), String>>,
) -> Result<(), String> {
    use std::ptr::null_mut;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        Media::{
            Audio::{
                waveInAddBuffer, waveInClose, waveInOpen, waveInPrepareHeader, waveInReset,
                waveInStart, waveInStop, waveInUnprepareHeader, CALLBACK_EVENT, WAVEFORMATEX,
                WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER, WHDR_DONE,
            },
            MMSYSERR_NOERROR,
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
    };

    const SAMPLE_RATE: u32 = 16_000;
    // 3 个 20ms 环形缓冲区：小块降低端点检测延迟，多缓冲避免重新提交时丢样。
    const BUFFER_BYTES: usize = 640; // 20ms
    const BUFFER_COUNT: usize = 3;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let event = unsafe { CreateEventW(null_mut(), 0, 0, std::ptr::null()) };
    if event == 0 {
        let _ = ready.send(Err("无法创建录音同步事件".to_string()));
        return Ok(());
    }
    let mut wave: isize = 0;
    let open = unsafe {
        waveInOpen(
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
        let _ = ready.send(Err(format!("无法打开麦克风（WinMM 错误 {open}）")));
        return Ok(());
    }
    let mut buffers: Vec<Vec<u8>> = (0..BUFFER_COUNT).map(|_| vec![0u8; BUFFER_BYTES]).collect();
    let mut headers: Vec<WAVEHDR> = buffers
        .iter_mut()
        .map(|data| WAVEHDR {
            lpData: data.as_mut_ptr(),
            dwBufferLength: BUFFER_BYTES as u32,
            dwBytesRecorded: 0,
            dwUser: 0,
            dwFlags: 0,
            dwLoops: 0,
            lpNext: null_mut(),
            reserved: 0,
        })
        .collect();
    let header_size = std::mem::size_of::<WAVEHDR>() as u32;
    let cleanup = |wave: isize, event: isize, headers: &mut [WAVEHDR], prepared: usize| unsafe {
        let _ = waveInStop(wave);
        let _ = waveInReset(wave);
        for header in headers.iter_mut().take(prepared) {
            let _ = waveInUnprepareHeader(wave, header, header_size);
        }
        let _ = waveInClose(wave);
        let _ = CloseHandle(event);
    };
    let mut prepared = 0usize;
    for index in 0..BUFFER_COUNT {
        let result = unsafe { waveInPrepareHeader(wave, &mut headers[index], header_size) };
        if result != MMSYSERR_NOERROR {
            cleanup(wave, event, &mut headers, prepared);
            let _ = ready.send(Err(format!("准备录音缓冲区失败（WinMM 错误 {result}）")));
            return Ok(());
        }
        prepared += 1;
    }
    for index in 0..BUFFER_COUNT {
        let result = unsafe { waveInAddBuffer(wave, &mut headers[index], header_size) };
        if result != MMSYSERR_NOERROR {
            cleanup(wave, event, &mut headers, prepared);
            let _ = ready.send(Err(format!("提交录音缓冲区失败（WinMM 错误 {result}）")));
            return Ok(());
        }
    }
    let started = unsafe { waveInStart(wave) };
    if started != MMSYSERR_NOERROR {
        cleanup(wave, event, &mut headers, prepared);
        let _ = ready.send(Err(format!("启动麦克风失败（WinMM 错误 {started}）")));
        return Ok(());
    }
    let _ = ready.send(Ok(()));
    let mut order: std::collections::VecDeque<usize> = (0..BUFFER_COUNT).collect();
    let mut last_chunk = Instant::now();
    let mut disconnected = false;
    while !stop.load(Ordering::Acquire) && !disconnected {
        let signaled = unsafe { WaitForSingleObject(event, 50) } == WAIT_OBJECT_0;
        let mut progressed = false;
        if signaled {
            while let Some(&front) = order.front() {
                if headers[front].dwFlags & WHDR_DONE == 0 {
                    break;
                }
                let index = order.pop_front().expect("front checked");
                progressed = true;
                last_chunk = Instant::now();
                let recorded = (headers[index].dwBytesRecorded as usize).min(BUFFER_BYTES);
                if recorded > 0 {
                    let samples: Vec<i16> = buffers[index][..recorded]
                        .chunks_exact(2)
                        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                        .collect();
                    // Bounded queue: drop the oldest unread audio rather than block
                    // capture if the consumer stalls.
                    if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) =
                        tx.try_send(Ok(samples))
                    {
                        disconnected = true;
                        break;
                    }
                }
                headers[index].dwBytesRecorded = 0;
                headers[index].dwFlags &= !WHDR_DONE;
                if unsafe { waveInAddBuffer(wave, &mut headers[index], header_size) }
                    != MMSYSERR_NOERROR
                {
                    let _ = tx.try_send(Err("重新提交录音缓冲区失败".to_string()));
                    disconnected = true;
                    break;
                }
                order.push_back(index);
            }
        }
        if !progressed && last_chunk.elapsed() > Duration::from_millis(500) {
            break;
        }
    }
    cleanup(wave, event, &mut headers, prepared);
    Ok(())
}

#[cfg(target_os = "linux")]
fn capture_linux(
    stop: Arc<AtomicBool>,
    tx: SyncSender<Result<Vec<i16>, String>>,
    ready: std::sync::mpsc::SyncSender<Result<(), String>>,
) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::raw::{c_int, c_uint, c_void};

    #[repr(C)]
    struct SndPcm(std::ffi::c_void);
    type SndPcmUFrames = usize;
    type SndPcmSFrames = isize;
    const STREAM_CAPTURE: c_int = 1;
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
        fn snd_pcm_readi(
            handle: *mut SndPcm,
            buffer: *mut c_void,
            size: SndPcmUFrames,
        ) -> SndPcmSFrames;
        fn snd_pcm_recover(handle: *mut SndPcm, error: c_int, silent: c_int) -> c_int;
        fn snd_pcm_close(handle: *mut SndPcm) -> c_int;
    }
    const RATE: usize = 16_000;
    let mut opened: Option<*mut SndPcm> = None;
    let mut last_error = -1;
    for device in crate::alsa_devices::candidates(true) {
        let Ok(name) = CString::new(device) else {
            continue;
        };
        let mut handle = std::ptr::null_mut();
        let result = unsafe { snd_pcm_open(&mut handle, name.as_ptr().cast(), STREAM_CAPTURE, 0) };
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
                RATE as c_uint,
                1,
                20_000,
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
        let _ = ready.send(Err(format!("无法打开 ALSA 麦克风（错误 {last_error}）")));
        return Ok(());
    };
    let _ = ready.send(Ok(()));
    let mut frames = vec![0i16; 320]; // 20ms
    while !stop.load(Ordering::Acquire) {
        let read =
            unsafe { snd_pcm_readi(handle, frames.as_mut_ptr() as *mut c_void, frames.len()) };
        if read < 0 {
            let recovered = unsafe { snd_pcm_recover(handle, read as c_int, 1) };
            if recovered < 0 {
                let _ = tx.try_send(Err(format!("ALSA 录音读取失败（错误 {recovered}）")));
                break;
            }
            continue;
        }
        let samples = frames[..read as usize].to_vec();
        let _ = tx.try_send(Ok(samples));
    }
    unsafe { snd_pcm_close(handle) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::PcmStream;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires a real capture device"]
    fn live_capture_delivers_pcm_chunks() {
        let mut stream = PcmStream::start().expect("open capture device");
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut captured = None;
        while Instant::now() < deadline {
            if let Some(chunk) = stream.try_recv() {
                captured = Some(chunk);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        stream.stop();
        let chunk = captured.expect("captured a chunk").expect("chunk ok");
        assert!(!chunk.is_empty());
    }
}
