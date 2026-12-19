//! Linux ALSA 设备候选：优先 `default`，失败时回退到 `/proc/asound/pcm`
//! 中实际可用的硬件设备（`plughw:card,device`）。
//!
//! 缺少 PulseAudio/PipeWire 的 ALSA 插件（例如 `libasound_module_pcm_pipewire.so`）
//! 时 `default` 会直接打开失败；此时直接使用内核暴露的 `plughw` 设备可以保证
//! 录音与播报仍然可用。

/// 返回按优先级排列的 ALSA PCM 设备名；`capture = true` 只挑有采集能力的设备。
pub(crate) fn candidates(capture: bool) -> Vec<String> {
    let mut preferred = Vec::new();
    let mut fallback = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/proc/asound/pcm") {
        for line in text.lines() {
            // 形如：`01-00: USB Audio : USB Audio : playback 1 : capture 1`
            let Some((head, rest)) = line.split_once(':') else {
                continue;
            };
            let Some((card, device)) = head.trim().split_once('-') else {
                continue;
            };
            let wanted = |keyword: &str| {
                rest.split(':').any(|part| {
                    let part = part.trim();
                    part.starts_with(keyword) && part.ends_with('1')
                })
            };
            let capable = if capture {
                wanted("capture")
            } else {
                wanted("playback")
            };
            if !capable {
                continue;
            }
            let name = format!("plughw:{},{}", card.trim(), device.trim());
            // 播报默认优先扬声器/耳机（非 HDMI）设备，避免无声的 HDMI 抢占。
            if line.to_ascii_lowercase().contains("hdmi") {
                if !fallback.contains(&name) {
                    fallback.push(name);
                }
            } else if !preferred.contains(&name) {
                preferred.push(name);
            }
        }
    }
    let mut out = vec!["default".to_string()];
    out.extend(preferred);
    out.extend(fallback);
    out
}

#[cfg(test)]
mod tests {
    use super::candidates;

    #[test]
    fn default_device_is_always_first() {
        let list = candidates(true);
        assert_eq!(list.first().map(String::as_str), Some("default"));
    }

    #[test]
    fn parses_hardware_lines() {
        let line = "01-00: USB Audio : USB Audio : playback 1 : capture 1";
        let (head, rest) = line.split_once(':').expect("colon");
        assert_eq!(head.trim(), "01-00");
        let wanted = |keyword: &str| {
            rest.split(':').any(|part| {
                let part = part.trim();
                part.starts_with(keyword) && part.ends_with('1')
            })
        };
        assert!(wanted("capture"));
        assert!(wanted("playback"));
    }
}
