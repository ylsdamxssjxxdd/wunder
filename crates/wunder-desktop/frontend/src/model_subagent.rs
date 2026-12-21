//! 模型配置页的「子智能体」能力组：设置页草稿 ↔ 模型卡片 ↔ 保存载荷的强类型
//! 视图。
//!
//! 语义与引擎的模型能力块一致：默认子智能体是全局单一席位（一个模型被标记后，
//! 其它模型的标记让位），最大数目是该线程同时可运行的子智能体数量，缺省 4、
//! 上限 64。旧模型没有这一块，读取时回落到「未启用 / 4」，行为保持不变。
//!
//! 校验单点在原生侧：Slint 只显示 [`SubagentCapability::parse_max`] 的结论，
//! 保存前的最后一道闸门同样走这里，输入非法时不会写出越界值。
use crate::{MainWindow, ModelCard};
use slint::ComponentHandle;

/// 子智能体并发上限的缺省值与硬上限，与引擎
/// `wunder_core::config::{DEFAULT_SUBAGENT_MAX_CONCURRENT, MAX_SUBAGENT_MAX_CONCURRENT}`
/// 保持一致；设置页只做展示层校验，保存时由 facade 用引擎常量再校验一次。
const DEFAULT_SUBAGENT_MAX_CONCURRENT: usize = 4;
const MAX_SUBAGENT_MAX_CONCURRENT: usize = 64;

/// UI 侧的子智能体能力块。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SubagentCapability {
    /// 本模型是否为默认子智能体。
    pub(crate) enabled: bool,
    /// 该线程同时可运行的子智能体数量，恒在 `1..=MAX`。
    pub(crate) max_concurrent: usize,
}

impl Default for SubagentCapability {
    fn default() -> Self {
        Self {
            enabled: false,
            max_concurrent: DEFAULT_SUBAGENT_MAX_CONCURRENT,
        }
    }
}

impl SubagentCapability {
    /// 存储值 → 能力块。空白上限按缺省 4；越界值收敛到有效区间，垃圾值回落
    /// 到缺省值，避免旧配置或手改文件把编辑器顶进非法状态。
    pub(crate) fn from_record(enabled: bool, max_concurrent: &str) -> Self {
        let trimmed = max_concurrent.trim();
        let max_concurrent = if trimmed.is_empty() {
            DEFAULT_SUBAGENT_MAX_CONCURRENT
        } else {
            match trimmed.parse::<usize>() {
                Ok(value) => value.clamp(1, MAX_SUBAGENT_MAX_CONCURRENT),
                Err(_) => DEFAULT_SUBAGENT_MAX_CONCURRENT,
            }
        };
        Self {
            enabled,
            max_concurrent,
        }
    }

    /// 编辑器文本：上限总以十进制正整数出现，编辑器里留空才会触发校验错误。
    pub(crate) fn max_text(&self) -> String {
        self.max_concurrent.to_string()
    }

    /// 解析编辑器输入：只接受十进制正整数，`1..=64` 之外的输入都是无效值。
    pub(crate) fn parse_max(raw: &str) -> Option<usize> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        trimmed
            .parse::<usize>()
            .ok()
            .filter(|value| (1..=MAX_SUBAGENT_MAX_CONCURRENT).contains(value))
    }

    /// 草稿卡片 → 能力块。非法输入不在这里兜底：保存闸门会拦下它，用户继续
    /// 看到自己输入的原值。
    pub(crate) fn from_card(card: &ModelCard) -> Self {
        Self {
            enabled: card.subagent_enabled,
            max_concurrent: Self::parse_max(card.subagent_max_concurrent.as_str())
                .unwrap_or(DEFAULT_SUBAGENT_MAX_CONCURRENT),
        }
    }
}

/// 把当前草稿的校验结论投影到 `model-subagent-max-error`（空串表示合法）。
///
/// 只在结论变化时写属性：设置页每次按键都会回到这里，Slint 对等值写入是空操作，
/// 但省掉一次字符串比较能少一次分配。
pub(crate) fn sync_error(app: &MainWindow) {
    let valid =
        SubagentCapability::parse_max(app.get_model_subagent_max_draft().as_str()).is_some();
    let message = if valid {
        String::new()
    } else {
        app.global::<crate::I18n>()
            .get_st_model_subagent_max_invalid()
            .to_string()
    };
    if app.get_model_subagent_max_error().as_str() != message {
        app.set_model_subagent_max_error(message.as_str().into());
    }
}

/// 保存被校验拦下时给用户的文案（非法上限优先说明）。
pub(crate) fn max_error_text(app: &MainWindow) -> String {
    app.global::<crate::I18n>()
        .get_st_model_subagent_max_invalid()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::SubagentCapability;

    #[test]
    fn parse_max_takes_positive_integers_within_the_engine_limit() {
        assert_eq!(SubagentCapability::parse_max("4"), Some(4));
        assert_eq!(SubagentCapability::parse_max(" 7 "), Some(7));
        assert_eq!(SubagentCapability::parse_max("1"), Some(1));
        assert_eq!(SubagentCapability::parse_max("64"), Some(64));
        assert_eq!(SubagentCapability::parse_max("006"), Some(6));
    }

    #[test]
    fn parse_max_rejects_blank_zero_overflow_and_non_numeric_text() {
        assert_eq!(SubagentCapability::parse_max(""), None);
        assert_eq!(SubagentCapability::parse_max("   "), None);
        assert_eq!(SubagentCapability::parse_max("0"), None);
        assert_eq!(SubagentCapability::parse_max("65"), None);
        assert_eq!(SubagentCapability::parse_max("-1"), None);
        assert_eq!(SubagentCapability::parse_max("4.5"), None);
        assert_eq!(SubagentCapability::parse_max("four"), None);
        assert_eq!(SubagentCapability::parse_max("+4"), None);
        assert_eq!(SubagentCapability::parse_max("1e3"), None);
    }

    #[test]
    fn legacy_records_fall_back_to_disabled_and_four() {
        let legacy = SubagentCapability::from_record(false, "");
        assert!(!legacy.enabled);
        assert_eq!(legacy.max_concurrent, 4);
        assert_eq!(legacy.max_text(), "4");
    }

    #[test]
    fn stored_max_is_clamped_and_garbage_uses_the_default() {
        assert_eq!(
            SubagentCapability::from_record(true, "16").max_concurrent,
            16
        );
        assert_eq!(
            SubagentCapability::from_record(false, " 8 ").max_concurrent,
            8
        );
        assert_eq!(
            SubagentCapability::from_record(false, "999").max_concurrent,
            64
        );
        assert_eq!(
            SubagentCapability::from_record(false, "0").max_concurrent,
            1
        );
        assert_eq!(
            SubagentCapability::from_record(false, "n/a").max_concurrent,
            4
        );
    }

    #[test]
    fn card_projection_reads_the_capability_group() {
        let mut card = crate::ModelCard::default();
        assert_eq!(
            SubagentCapability::from_card(&card),
            SubagentCapability::default()
        );

        card.subagent_enabled = true;
        card.subagent_max_concurrent = "12".into();
        let capability = SubagentCapability::from_card(&card);
        assert!(capability.enabled);
        assert_eq!(capability.max_concurrent, 12);
        assert_eq!(capability.max_text(), "12");
    }
}
