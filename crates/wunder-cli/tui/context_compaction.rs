//! A readable inset of the context map; its rows never contribute to token area.
use super::context_window::{ContextState, ContextWindowView};
use std::sync::Arc;
use wunder_server::context_window::{compaction_preview, CompactionDisplay};
use wunder_server::workspace::WorkspaceManager;

pub(crate) async fn populate(
    view: &mut ContextWindowView,
    workspace: &Arc<WorkspaceManager>,
    owner: &str,
    session: &str,
) {
    view.display = workspace
        .load_compaction_display_async(owner, session)
        .await;
    if view.display.is_some() || view.state != ContextState::Observed {
        return;
    }
    // Older persisted composition rows have no source counts. Use their own
    // cached item only; no other session's body and no invented input history.
    let Some(row) = view
        .items
        .iter()
        .find(|r| r.slot == 6 && r.tag == "summary")
    else {
        return;
    };
    if let Some(text) = workspace.context_text(owner, session, 6, &row.tag, &row.name, row.count) {
        view.display = Some(CompactionDisplay {
            summary_preview: compaction_preview(&text),
            has_summary: true,
            ..Default::default()
        });
    }
}

pub(crate) fn lines(view: &ContextWindowView, zh: bool) -> Vec<String> {
    if view.display.is_none() && !view.thread_compacted && !view.has_compaction {
        return vec![];
    }
    let mut lines = vec![(if zh {
        "上下文压缩"
    } else {
        "Context compaction"
    })
    .to_owned()];
    let source = view.display.as_ref().and_then(|d| {
        if !d.source_preview.is_empty() {
            return Some(d.source_preview.clone());
        }
        let labels = if zh {
            ["条用户消息", "条助手消息", "项工具结果"]
        } else {
            [" user messages", " assistant messages", " tool results"]
        };
        let parts = [d.source_users, d.source_assistants, d.source_tools]
            .into_iter()
            .zip(labels)
            .filter(|(n, _)| *n > 0)
            .map(|(n, label)| format!("{n}{label}"))
            .collect::<Vec<_>>();
        (!parts.is_empty()).then(|| parts.join(" · "))
    });
    if let Some(source) = source {
        lines.push(format!(
            "{}{source}",
            if zh { "来源：" } else { "Source: " }
        ));
    }
    if let Some(result) = view
        .display
        .as_ref()
        .map(|d| d.summary_preview.trim())
        .filter(|s| !s.is_empty())
    {
        lines.push(format!(
            "{}{result}",
            if zh { "摘要：" } else { "Summary: " }
        ));
    } else {
        lines.push(
            (if zh {
                "已压缩；没有可展示的结果节选。"
            } else {
                "Compacted; no result excerpt available."
            })
            .to_owned(),
        );
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_is_readable_without_a_request_and_takes_no_tokens() {
        let mut view = super::super::context_window::project(None, 1000, true, true);
        view.display = Some(CompactionDisplay {
            source_preview: "核对样本".into(),
            summary_preview: "已核对两份。".into(),
            has_summary: true,
            ..Default::default()
        });
        assert_eq!(
            lines(&view, true),
            ["上下文压缩", "来源：核对样本", "摘要：已核对两份。"]
        );
        assert_eq!((view.used, view.parts.len()), (0, 0));
        let empty = super::super::context_window::project(None, 1000, false, true);
        assert!(lines(&empty, true).is_empty());
    }
}
