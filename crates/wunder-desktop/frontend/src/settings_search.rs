//! §9.1 settings search: one place that decides which of the eleven
//! categories a query keeps.
//!
//! The match runs natively because Slint 1.18 strings expose only is-empty /
//! to-lowercase / starts-with / ends-with / replace-all — there is no substring
//! test, and no bitwise operator to ship a mask either. The result is therefore
//! one boolean per category, in navigation order.
//!
//! The native shell and the in-memory preview both call this, so the two can
//! never disagree about what the search box does.

/// Category keywords for the search box. i18n lives on the Slint side, so the
/// filter keys off the same two languages the shell ships. The order is the
/// navigation order: general, runtime, account, models, MCP, skills, agent,
/// companion, cron, memory, channels, archived threads, data and automation.
/// Help is not a category — it opens from a button on the general page.
const SETTINGS_CATEGORY_LABELS: &[&[&str]] = &[
    &[
        "常规",
        "常规设置",
        "general",
        "关闭",
        "托盘",
        "退出",
        "最小化",
        "开机自启",
        "自启",
        "启动",
        "close",
        "tray",
        "quit",
        "autostart",
        "startup",
        "login",
    ],
    &["本地运行时", "运行时", "runtime", "node bash 路径 语法"],
    &["账号", "个人资料 眺望心舰", "account 3d wunder"],
    &["模型", "模型设置", "模型配置", "models"],
    &["MCP 服务", "MCP", "mcp", "工具"],
    &["技能", "技能工具", "skill", "skills"],
    &["智能体", "智能体设置", "agent"],
    &["伙伴", "桌宠", "形象库", "companion"],
    &["定时任务", "计划任务", "scheduled"],
    &["记忆碎片", "记忆", "memories"],
    &["渠道设置", "渠道", "channels"],
    &["归档线程", "归档", "archived"],
    &[
        "数据与恢复",
        "备份",
        "恢复",
        "崩溃日志",
        "data recovery backup restore crash",
    ],
    &[
        "堕落",
        "堕落模式",
        "自动化",
        "dive",
        "corrupt",
        "输入条",
        "语音",
        "热键",
        "automation",
        "角色",
        "brain",
        "speech",
        "decide",
        "motor",
        "verify",
        "思考等级",
        "reasoning",
        "thinking",
        "全双工",
        "full-duplex",
        "手动语音识别",
        "F3",
        "语音播报",
        "tts",
        "hud",
    ],
];

/// How many categories the navigation defines. The shell's initial flag list has
/// to match.
pub const SETTINGS_CATEGORY_COUNT: usize = SETTINGS_CATEGORY_LABELS.len();

/// One flag per category: an empty query keeps everything, otherwise a category
/// matches when any of its keywords contains the needle.
pub fn category_flags(query: &str) -> Vec<bool> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return vec![true; SETTINGS_CATEGORY_COUNT];
    }
    SETTINGS_CATEGORY_LABELS
        .iter()
        .map(|keywords| {
            keywords
                .iter()
                .any(|keyword| keyword.to_lowercase().contains(&needle))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{category_flags, SETTINGS_CATEGORY_COUNT};

    #[test]
    fn empty_query_keeps_every_category() {
        let flags = category_flags("   ");
        assert_eq!(flags.len(), SETTINGS_CATEGORY_COUNT);
        assert!(flags.iter().all(|flag| *flag));
    }

    #[test]
    fn query_matches_case_insensitively_across_languages() {
        let models = category_flags("MODEL");
        assert_eq!(models.iter().filter(|flag| **flag).count(), 1);
        assert!(models[3], "models should match its english keyword");
        let chinese = category_flags("记忆");
        assert!(chinese[9], "memories should match its chinese label");
        assert!(!chinese[0]);
    }

    /// A query that matches nothing must yield no flags: the navigation then
    /// shows its empty state rather than silently listing everything.
    #[test]
    fn unknown_query_hides_every_category() {
        let flags = category_flags("zzzz-no-such-category");
        assert_eq!(flags.iter().filter(|flag| **flag).count(), 0);
    }

    /// The shell hard-codes the initial flag list, so the count is a contract.
    #[test]
    fn category_count_matches_the_navigation() {
        assert_eq!(SETTINGS_CATEGORY_COUNT, 14);
    }

    #[test]
    fn corrupt_mode_is_searchable_by_new_and_old_names() {
        for query in ["堕落", "堕落模式", "corrupt", "自动化", "dive"] {
            let flags = category_flags(query);
            assert!(
                flags[13],
                "{query} should match the Corrupt settings category"
            );
            assert_eq!(flags.iter().filter(|flag| **flag).count(), 1);
        }
    }
}
