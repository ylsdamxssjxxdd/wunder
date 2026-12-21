//! Dive 确定性指令的零模型快路。
//!
//! 只接受完整、无需屏幕状态即可确定含义的指令。复合句、目标定位、
//! 风险操作和依赖当前状态的操作继续走模型链路。

use crate::config::Config;
use anyhow::{anyhow, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiveFastActionKind {
    Scroll { steps: i32 },
    Key { keys: &'static str, repeat: usize },
    Move { x: i32, y: i32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiveFastAction {
    pub kind: DiveFastActionKind,
    pub name: &'static str,
    pub summary: &'static str,
    pub early_safe: bool,
}

impl DiveFastAction {
    const fn key(
        keys: &'static str,
        repeat: usize,
        name: &'static str,
        summary: &'static str,
    ) -> Self {
        Self {
            kind: DiveFastActionKind::Key { keys, repeat },
            name,
            summary,
            early_safe: false,
        }
    }

    const fn scroll(steps: i32, name: &'static str, summary: &'static str) -> Self {
        Self {
            kind: DiveFastActionKind::Scroll { steps },
            name,
            summary,
            early_safe: false,
        }
    }

    const fn move_pointer(x: i32, y: i32) -> Self {
        Self {
            kind: DiveFastActionKind::Move { x, y },
            name: "move_mouse",
            summary: "已移动鼠标",
            early_safe: false,
        }
    }

    const fn zoom_reset() -> Self {
        Self {
            kind: DiveFastActionKind::Key {
                keys: "ctrl+0",
                repeat: 1,
            },
            name: "zoom_reset",
            summary: "已重置页面缩放",
            early_safe: true,
        }
    }

    pub fn fingerprint(&self) -> String {
        match self.kind {
            DiveFastActionKind::Scroll { steps } => format!("scroll:{steps}"),
            DiveFastActionKind::Key { keys, repeat } => format!("key:{keys}:{repeat}"),
            DiveFastActionKind::Move { x, y } => format!("move:{x}:{y}"),
        }
    }
}

fn normalized(text: &str) -> String {
    let mut value = text
        .trim()
        .trim_end_matches(|ch: char| {
            matches!(ch, '。' | '！' | '!' | '？' | '?' | '.' | '，' | ',')
        })
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect::<String>();
    for prefix in [
        "能不能帮我",
        "可不可以帮我",
        "可以帮我",
        "麻烦你",
        "请你",
        "你帮我",
        "帮我",
        "给我",
        "请",
    ] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest.to_string();
            break;
        }
    }
    value
}

fn without_single_action_suffix(value: &str) -> &str {
    value
        .strip_suffix("，只执行这一步，不要解释")
        .or_else(|| value.strip_suffix("只执行这一步，不要解释"))
        .unwrap_or(value)
}

fn parse_pointer_move(value: &str) -> Option<DiveFastAction> {
    let coordinates = [
        "将鼠标移动到截图坐标",
        "把鼠标移动到截图坐标",
        "鼠标移动到截图坐标",
        "将鼠标移动到屏幕像素坐标",
        "把鼠标移动到屏幕像素坐标",
        "鼠标移动到屏幕像素坐标",
        "movemouseto",
    ]
    .iter()
    .find_map(|prefix| value.strip_prefix(prefix))?;
    let coordinates = coordinates.strip_prefix('(')?.strip_suffix(')')?;
    let (x, y) = coordinates.split_once(',')?;
    let x = x.parse::<i32>().ok().filter(|x| *x >= 0)?;
    let y = y.parse::<i32>().ok().filter(|y| *y >= 0)?;
    Some(DiveFastAction::move_pointer(x, y))
}

fn parse_quantified_scroll(value: &str) -> Option<DiveFastAction> {
    for (prefix, direction, name, summary) in [
        ("在当前位置向下滚动", -1, "scroll_down", "已向下滚动"),
        ("向下滚动", -1, "scroll_down", "已向下滚动"),
        ("在当前位置向上滚动", 1, "scroll_up", "已向上滚动"),
        ("向上滚动", 1, "scroll_up", "已向上滚动"),
    ] {
        if let Some(steps) = value
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix('格'))
        {
            let steps = steps
                .parse::<i32>()
                .ok()
                .filter(|steps| (1..=100).contains(steps))?;
            return Some(DiveFastAction::scroll(direction * steps, name, summary));
        }
    }
    None
}

pub fn parse_dive_fast_action(text: &str) -> Option<DiveFastAction> {
    let value = normalized(text);
    let value = without_single_action_suffix(&value);
    let action = match value {
        "向下滚动" | "向下滚" | "往下滚" | "向下滚动页面" | "scrolldown" => {
            DiveFastAction::scroll(-5, "scroll_down", "已向下滚动")
        }
        "向上滚动" | "向上滚" | "往上滚" | "向上滚动页面" | "scrollup" => {
            DiveFastAction::scroll(5, "scroll_up", "已向上滚动")
        }
        "向下滚一点" | "向下滚动一点" | "往下滚一点" => {
            DiveFastAction::scroll(-2, "scroll_down_small", "已向下滚动一点")
        }
        "向上滚一点" | "向上滚动一点" | "往上滚一点" => {
            DiveFastAction::scroll(2, "scroll_up_small", "已向上滚动一点")
        }
        "向下滚一屏" | "下一页" | "pagedown" => {
            DiveFastAction::key("pagedown", 1, "page_down", "已向下翻页")
        }
        "向上滚一屏" | "pageup" => DiveFastAction::key("pageup", 1, "page_up", "已向上翻页"),
        "下一个标签页" | "下个标签页" | "下一标签页" | "nexttab" => {
            DiveFastAction::key("ctrl+tab", 1, "next_tab", "已切换到下一个标签页")
        }
        "上一个标签页" | "上个标签页" | "上一标签页" | "previoustab" => {
            DiveFastAction::key("ctrl+shift+tab", 1, "previous_tab", "已切换到上一个标签页")
        }
        "新建标签页" | "打开新标签页" | "新标签页" | "newtab" => {
            DiveFastAction::key("ctrl+t", 1, "new_tab", "已新建标签页")
        }
        "刷新" | "刷新页面" | "重新加载" | "按下f5刷新当前页面" | "reload" => {
            DiveFastAction::key("f5", 1, "refresh", "已刷新页面")
        }
        "后退" | "返回上一页" | "回到上一页" | "back" => {
            DiveFastAction::key("alt+left", 1, "back", "已返回上一页")
        }
        "前进" | "forward" => DiveFastAction::key("alt+right", 1, "forward", "已前进"),
        "放大" | "放大页面" | "页面放大" | "放大一点" | "zoomin" => {
            DiveFastAction::key("ctrl+=", 1, "zoom_in", "已放大页面")
        }
        "缩小" | "缩小页面" | "页面缩小" | "缩小一点" | "zoomout" => {
            DiveFastAction::key("ctrl+-", 1, "zoom_out", "已缩小页面")
        }
        "重置缩放" | "恢复缩放" | "还原缩放" | "zoomreset" => {
            DiveFastAction::zoom_reset()
        }
        "暂停播放" | "继续播放" | "播放暂停" => {
            DiveFastAction::key("mediaplaypause", 1, "media_play_pause", "已切换播放状态")
        }
        "音量调大" | "调大音量" | "声音大一点" | "音量大一点" | "增大音量" => {
            DiveFastAction::key("volumeup", 2, "volume_up", "已调大音量")
        }
        "音量调小" | "调小音量" | "声音小一点" | "音量小一点" | "降低音量" => {
            DiveFastAction::key("volumedown", 2, "volume_down", "已调小音量")
        }
        _ => return parse_pointer_move(value).or_else(|| parse_quantified_scroll(value)),
    };
    Some(action)
}

pub fn parse_early_dive_fast_action(text: &str) -> Option<DiveFastAction> {
    parse_dive_fast_action(text).filter(|action| action.early_safe)
}

#[derive(Clone, Debug)]
pub struct DiveFastExecution {
    pub action: String,
    pub summary: String,
    pub dry_run: bool,
    pub fingerprint: String,
}

pub fn try_execute_dive_fast_action(
    config: &Config,
    text: &str,
) -> Result<Option<DiveFastExecution>> {
    let Some(action) = parse_dive_fast_action(text) else {
        return Ok(None);
    };
    if config.tools.automation.requires_step_approval() {
        return Ok(None);
    }
    execute_action(config, action).map(Some)
}

pub fn try_execute_early_dive_fast_action(
    config: &Config,
    text: &str,
) -> Result<Option<DiveFastExecution>> {
    let Some(action) = parse_early_dive_fast_action(text) else {
        return Ok(None);
    };
    if config.tools.automation.requires_step_approval() {
        return Ok(None);
    }
    execute_action(config, action).map(Some)
}

fn execute_action(config: &Config, action: DiveFastAction) -> Result<DiveFastExecution> {
    if !config.tools.automation.enabled {
        return Err(anyhow!("堕落模式未开启"));
    }
    let dry_run = config.tools.automation.is_dry_run();
    if !dry_run {
        execute_native(&action)?;
    }
    Ok(DiveFastExecution {
        action: action.name.to_string(),
        summary: if dry_run {
            format!("只规划，不执行：{}", action.summary)
        } else {
            action.summary.to_string()
        },
        dry_run,
        fingerprint: action.fingerprint(),
    })
}

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
fn execute_native(action: &DiveFastAction) -> Result<()> {
    use crate::services::tools::desktop_control as dc;
    match action.kind {
        DiveFastActionKind::Scroll { steps } => {
            let (x, y) = match dc::cursor_pos() {
                Some(point) => point,
                None => {
                    let (width, height) = dc::screen_size()?;
                    (width / 2, height / 2)
                }
            };
            dc::mouse_scroll(x, y, steps)
        }
        DiveFastActionKind::Key { keys, repeat } => {
            for _ in 0..repeat {
                dc::send_key_sequence(keys)?;
            }
            Ok(())
        }
        DiveFastActionKind::Move { x, y } => {
            let (width, height) = dc::screen_size()?;
            if x < 0 || y < 0 || x >= width || y >= height {
                return Err(anyhow!("pointer coordinate is outside the desktop"));
            }
            dc::move_pointer(x, y)
        }
    }
}

#[cfg(not(all(feature = "desktop-control", any(windows, target_os = "linux"))))]
fn execute_native(_action: &DiveFastAction) -> Result<()> {
    Err(anyhow!("desktop-control feature is disabled"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_commands_have_exact_actions() {
        let cases = [
            ("向下滚动", "scroll:-5"),
            ("请向上滚一点", "scroll:2"),
            ("向下滚一屏", "key:pagedown:1"),
            ("下一个标签页", "key:ctrl+tab:1"),
            ("上个标签页", "key:ctrl+shift+tab:1"),
            ("新建标签页", "key:ctrl+t:1"),
            ("刷新页面", "key:f5:1"),
            ("返回上一页", "key:alt+left:1"),
            ("放大页面", "key:ctrl+=:1"),
            ("缩小页面", "key:ctrl+-:1"),
            ("重置缩放", "key:ctrl+0:1"),
            ("继续播放", "key:mediaplaypause:1"),
            ("声音大一点", "key:volumeup:2"),
            ("scroll down", "scroll:-5"),
            ("next tab", "key:ctrl+tab:1"),
            (
                "将鼠标移动到截图坐标(400,360)，只执行这一步，不要解释。",
                "move:400:360",
            ),
            ("move mouse to (320, 240)", "move:320:240"),
            (
                "在当前位置向下滚动5格，只执行这一步，不要解释。",
                "scroll:-5",
            ),
            ("向上滚动3格", "scroll:3"),
            ("按下 F5 刷新当前页面，只执行这一步，不要解释。", "key:f5:1"),
        ];
        for (text, fingerprint) in cases {
            let action =
                parse_dive_fast_action(text).unwrap_or_else(|| panic!("should match: {text}"));
            assert_eq!(action.fingerprint(), fingerprint, "input: {text}");
        }
    }

    #[test]
    fn compound_ambiguous_and_stateful_commands_fall_back_to_model() {
        for text in [
            "向下滚动然后点击搜索",
            "点击搜索按钮",
            "静音",
            "取消静音",
            "打开设置并开启深色模式",
            "发送",
            "删除文件",
            "最大化当前窗口",
            "输入你好",
            "这个页面讲了什么",
            "再来一点",
            "上一页",
            "将鼠标移动到截图坐标(400,360)然后点击",
            "向下滚动0格",
            "向下滚动101格",
            "",
        ] {
            assert_eq!(
                parse_dive_fast_action(text),
                None,
                "should not match: {text}"
            );
        }
    }

    #[test]
    fn early_whitelist_is_deliberately_narrow() {
        let action = parse_early_dive_fast_action("重置缩放").expect("zoom reset is idempotent");
        assert!(action.early_safe);
        for text in ["向下滚动", "继续播放", "音量调大", "下一个标签页"] {
            assert_eq!(parse_early_dive_fast_action(text), None);
        }
    }

    #[test]
    fn confirm_all_stays_on_the_model_approval_path() {
        let mut config = Config::default();
        config.tools.automation.enabled = true;
        config.tools.automation.execution_mode = "confirm_all".into();
        assert!(try_execute_dive_fast_action(&config, "向下滚动")
            .expect("mode check")
            .is_none());
    }

    #[test]
    fn dry_run_parses_without_touching_the_desktop() {
        let mut config = Config::default();
        config.tools.automation.enabled = true;
        config.tools.automation.execution_mode = "dry_run".into();
        let result = try_execute_dive_fast_action(&config, "重置缩放")
            .expect("dry run")
            .expect("matched");
        assert!(result.dry_run);
        assert!(result.summary.contains("只规划"));
    }
}
