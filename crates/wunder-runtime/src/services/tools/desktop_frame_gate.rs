//! 变化帧门控（FrameGate）：只在画面或窗口状态真正变化时上传新帧。
//!
//! 参考 DeskDive 的 frame gate：本地每次截屏后先比较亮度网格与操作系统快照
//! （活动窗口、标题、窗口几何、屏幕尺寸），只有真正变化时才把新帧交给模型；
//! 画面未变时复用上一次观测编号，不重复附图和消耗视觉 token。

use super::desktop_control_impl::{FrameLumaDelta, FrameSignature};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// 操作系统侧轻量快照：判断焦点、标题、窗口几何与屏幕是否变化。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OsSnapshot {
    pub(crate) window_id: Option<u64>,
    pub(crate) window_title: Option<String>,
    /// (x, y, width, height)
    pub(crate) window_rect: Option<(i32, i32, i32, i32)>,
    pub(crate) screen_width: i32,
    pub(crate) screen_height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChangeReason {
    Initial,
    ContentChanged,
    GeometryChanged,
    MonitorChanged,
    FocusChanged,
    TitleChanged,
    Unchanged,
}

impl ChangeReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::ContentChanged => "content_changed",
            Self::GeometryChanged => "geometry_changed",
            Self::MonitorChanged => "monitor_changed",
            Self::FocusChanged => "focus_changed",
            Self::TitleChanged => "title_changed",
            Self::Unchanged => "unchanged",
        }
    }
}

/// 一次观测的门控结论。`send_frame` 为真时才应把当前截图作为新观测返回。
#[derive(Clone, Debug)]
pub(crate) struct FrameDelta {
    pub(crate) send_frame: bool,
    pub(crate) reason: ChangeReason,
    /// 新帧的编号；画面未变时等于上一次已发送的编号。
    pub(crate) observation_id: u64,
    pub(crate) last_sent_observation_id: Option<u64>,
    pub(crate) changed_ratio: f64,
    /// 归一化坐标（0..10000）的脏矩形，仅内容变化时有值。
    pub(crate) dirty_rect: Option<[i32; 4]>,
    /// 变化只是光标闪烁/指针移动等小范围窄竖条，不算画面变化。
    pub(crate) cursor_only: bool,
    pub(crate) title_changed: bool,
    pub(crate) focus_changed: bool,
    pub(crate) geometry_changed: bool,
    pub(crate) monitor_changed: bool,
}

impl FrameDelta {
    pub(crate) fn is_sent(&self) -> bool {
        self.send_frame
    }
}

/// OS 谓词：活动窗口标题是否包含目标文字（忽略大小写）。
pub(crate) fn title_contains(os: &OsSnapshot, expected: &str) -> bool {
    os.window_title
        .as_deref()
        .map(|title| title.to_lowercase().contains(&expected.to_lowercase()))
        .unwrap_or(false)
}

/// OS 谓词：窗口焦点或标题是否变化。
pub(crate) fn window_changed(before: &OsSnapshot, after: &OsSnapshot) -> bool {
    before.window_id != after.window_id || before.window_title != after.window_title
}

#[derive(Clone)]
struct Baseline {
    observation_id: u64,
    signature: FrameSignature,
    os: OsSnapshot,
}

#[derive(Clone, Default)]
pub(crate) struct FrameGateState {
    baseline: Option<Baseline>,
}

impl FrameGateState {
    /// 与上一次已发送帧比较，返回是否应发送新帧。
    pub(crate) fn observe(&self, signature: &FrameSignature, os: &OsSnapshot) -> FrameDelta {
        let Some(base) = self.baseline.as_ref() else {
            return FrameDelta {
                send_frame: true,
                reason: ChangeReason::Initial,
                observation_id: 1,
                last_sent_observation_id: None,
                changed_ratio: 1.0,
                dirty_rect: None,
                cursor_only: false,
                title_changed: false,
                focus_changed: false,
                geometry_changed: false,
                monitor_changed: false,
            };
        };
        let luma: FrameLumaDelta = base.signature.luma_delta(signature);
        let monitor_changed = base.os.screen_width != os.screen_width
            || base.os.screen_height != os.screen_height;
        let geometry_changed = base.os.window_rect != os.window_rect;
        let focus_changed = base.os.window_id != os.window_id;
        let title_changed = base.os.window_title != os.window_title;
        let content_changed = luma.changed_ratio > 0.0 && !luma.cursor_only;
        let send_frame = content_changed
            || monitor_changed
            || geometry_changed
            || focus_changed
            || title_changed;
        let reason = if !send_frame {
            ChangeReason::Unchanged
        } else if monitor_changed {
            ChangeReason::MonitorChanged
        } else if geometry_changed {
            ChangeReason::GeometryChanged
        } else if focus_changed {
            ChangeReason::FocusChanged
        } else if content_changed {
            ChangeReason::ContentChanged
        } else {
            ChangeReason::TitleChanged
        };
        let observation_id = if send_frame {
            base.observation_id + 1
        } else {
            base.observation_id
        };
        FrameDelta {
            send_frame,
            reason,
            observation_id,
            last_sent_observation_id: Some(base.observation_id),
            changed_ratio: luma.changed_ratio,
            dirty_rect: luma.dirty_rect,
            cursor_only: luma.cursor_only,
            title_changed,
            focus_changed,
            geometry_changed,
            monitor_changed,
        }
    }

    /// 把已发送的观测提升为基线（未发送的帧不更新基线）。
    pub(crate) fn mark_sent(
        &mut self,
        observation_id: u64,
        signature: &FrameSignature,
        os: &OsSnapshot,
    ) {
        self.baseline = Some(Baseline {
            observation_id,
            signature: signature.clone(),
            os: os.clone(),
        });
    }
}

const MAX_GATE_SESSIONS: usize = 32;

struct SessionGate {
    state: FrameGateState,
    last_used: Instant,
}

static GATES: OnceLock<Mutex<HashMap<String, SessionGate>>> = OnceLock::new();

fn gates() -> &'static Mutex<HashMap<String, SessionGate>> {
    GATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(session_id: &str) -> String {
    if session_id.is_empty() {
        "default".to_string()
    } else {
        session_id.to_string()
    }
}

/// 以会话为隔离键做一次门控观测。
pub(crate) fn observe(session_id: &str, signature: &FrameSignature, os: &OsSnapshot) -> FrameDelta {
    let key = key(session_id);
    let mut map = match gates().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !map.contains_key(&key) && map.len() >= MAX_GATE_SESSIONS {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(name, _)| name.clone())
        {
            map.remove(&oldest);
        }
    }
    let entry = map.entry(key).or_insert_with(|| SessionGate {
        state: FrameGateState::default(),
        last_used: Instant::now(),
    });
    entry.last_used = Instant::now();
    entry.state.observe(signature, os)
}

/// 把一次已发送观测提升为该会话的新基线。
pub(crate) fn mark_sent(
    session_id: &str,
    observation_id: u64,
    signature: &FrameSignature,
    os: &OsSnapshot,
) {
    let key = key(session_id);
    let mut map = match gates().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let entry = map.entry(key).or_insert_with(|| SessionGate {
        state: FrameGateState::default(),
        last_used: Instant::now(),
    });
    entry.last_used = Instant::now();
    entry.state.mark_sent(observation_id, signature, os);
}

/// 清空会话基线（测试或会话结束后使用）。
pub(crate) fn reset(session_id: &str) {
    let key = key(session_id);
    if let Ok(mut map) = gates().lock() {
        map.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::tools::desktop_control_impl::frame_signature;

    fn solid(width: usize, height: usize, value: u8) -> Vec<u8> {
        let mut rgba = vec![value; width * height * 4];
        for pixel in rgba.chunks_mut(4) {
            pixel[3] = 255;
        }
        rgba
    }

    fn os_snapshot(title: &str) -> OsSnapshot {
        OsSnapshot {
            window_id: Some(1),
            window_title: Some(title.to_string()),
            window_rect: Some((0, 0, 128, 72)),
            screen_width: 128,
            screen_height: 72,
        }
    }

    #[test]
    fn unchanged_frame_is_suppressed_and_cursor_flicker_ignored() {
        let width = 128usize;
        let height = 72usize;
        let base = solid(width, height, 100);
        let sig = frame_signature(&base, width, height, &[]);
        let os = os_snapshot("Editor");
        let mut gate = FrameGateState::default();
        let first = gate.observe(&sig, &os);
        assert!(first.send_frame);
        assert_eq!(first.reason, ChangeReason::Initial);
        gate.mark_sent(first.observation_id, &sig, &os);

        let same = gate.observe(&sig, &os);
        assert!(!same.send_frame);
        assert_eq!(same.reason, ChangeReason::Unchanged);
        assert_eq!(same.observation_id, 1);

        // 单列窄竖条（输入光标闪烁/指针移动）不应触发上传。
        let mut caret = base.clone();
        for y in 10..20 {
            let offset = (y * width + 40) * 4;
            caret[offset] = 240;
            caret[offset + 1] = 240;
            caret[offset + 2] = 240;
        }
        let caret_sig = frame_signature(&caret, width, height, &[]);
        let cursor = gate.observe(&caret_sig, &os);
        assert!(cursor.cursor_only);
        assert!(!cursor.send_frame);
        assert_eq!(cursor.reason, ChangeReason::Unchanged);
    }

    #[test]
    fn content_focus_and_geometry_changes_send_frame() {
        let width = 128usize;
        let height = 72usize;
        let base = solid(width, height, 100);
        let sig = frame_signature(&base, width, height, &[]);
        let os = os_snapshot("Editor");
        let mut gate = FrameGateState::default();
        let first = gate.observe(&sig, &os);
        gate.mark_sent(first.observation_id, &sig, &os);

        let mut changed = base.clone();
        for y in 10..50 {
            for x in 20..90 {
                let offset = (y * width + x) * 4;
                changed[offset] = 250;
                changed[offset + 1] = 250;
                changed[offset + 2] = 250;
            }
        }
        let changed_sig = frame_signature(&changed, width, height, &[]);
        let delta = gate.observe(&changed_sig, &os);
        assert!(delta.send_frame);
        assert_eq!(delta.reason, ChangeReason::ContentChanged);
        assert!(delta.dirty_rect.is_some());
        assert_eq!(delta.observation_id, 2);

        // 未 mark_sent 时基线不变，编号保持不变。
        let again = gate.observe(&changed_sig, &os);
        assert_eq!(again.observation_id, 2);

        let mut moved = os.clone();
        moved.window_rect = Some((10, 10, 128, 72));
        let geometry = gate.observe(&sig, &moved);
        assert!(geometry.send_frame);
        assert_eq!(geometry.reason, ChangeReason::GeometryChanged);

        let mut focus = os.clone();
        focus.window_id = Some(2);
        focus.window_title = Some("Browser".to_string());
        let focus_delta = gate.observe(&sig, &focus);
        assert!(focus_delta.send_frame);
        assert_eq!(focus_delta.reason, ChangeReason::FocusChanged);
        assert!(focus_delta.title_changed);
    }
}
