use std::time::{Duration, Instant};

const REFRESH_INTERVAL: Duration = Duration::from_millis(250);

pub(crate) struct BackgroundTaskFooter {
    summary: Option<String>,
    session_id: String,
    refreshed_at: Option<Instant>,
}

impl BackgroundTaskFooter {
    pub(crate) fn new(session_id: &str) -> Self {
        Self {
            summary: None,
            session_id: session_id.to_string(),
            refreshed_at: None,
        }
    }

    /// `counts` returns `(background_commands, running_subagents)`: both are
    /// background work that outlives the visible turn, so the footer reports
    /// them together and refreshes at the same bounded cadence.
    pub(crate) fn summary(
        &mut self,
        session_id: &str,
        is_zh: bool,
        counts: impl FnOnce() -> (usize, usize),
    ) -> Option<String> {
        let session_changed = self.session_id != session_id;
        let fresh = self
            .refreshed_at
            .is_some_and(|at| at.elapsed() < REFRESH_INTERVAL);
        if !session_changed && fresh {
            return self.summary.clone();
        }
        let (background_tasks, subagents) = counts();
        self.summary = format_summary(background_tasks, subagents, is_zh);
        self.session_id = session_id.to_string();
        self.refreshed_at = Some(Instant::now());
        self.summary.clone()
    }
}

fn format_summary(background_tasks: usize, subagents: usize, is_zh: bool) -> Option<String> {
    if background_tasks == 0 && subagents == 0 {
        return None;
    }
    Some(if is_zh {
        match (background_tasks, subagents) {
            (tasks, 0) => format!("{tasks} 个后台任务运行中"),
            (0, agents) => format!("{agents} 个子智能体运行中"),
            (tasks, agents) => format!("{tasks} 个后台任务、{agents} 个子智能体运行中"),
        }
    } else {
        let terminal = if background_tasks == 1 {
            "terminal"
        } else {
            "terminals"
        };
        let agent = if subagents == 1 {
            "subagent"
        } else {
            "subagents"
        };
        match (background_tasks, subagents) {
            (tasks, 0) => format!("{tasks} background {terminal} running"),
            (0, agents) => format!("{agents} {agent} running"),
            (tasks, agents) => {
                format!("{tasks} background {terminal} · {agents} {agent} running")
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_is_compact_and_localized() {
        assert_eq!(format_summary(0, 0, false), None);
        assert_eq!(
            format_summary(1, 0, false).as_deref(),
            Some("1 background terminal running")
        );
        assert_eq!(
            format_summary(2, 0, false).as_deref(),
            Some("2 background terminals running")
        );
        assert_eq!(
            format_summary(0, 1, false).as_deref(),
            Some("1 subagent running")
        );
        assert_eq!(
            format_summary(0, 2, false).as_deref(),
            Some("2 subagents running")
        );
        assert_eq!(
            format_summary(2, 1, false).as_deref(),
            Some("2 background terminals · 1 subagent running")
        );
        assert_eq!(
            format_summary(3, 0, true).as_deref(),
            Some("3 个后台任务运行中")
        );
        assert_eq!(format_summary(0, 1, true).as_deref(), Some("1 个子智能体运行中"));
        assert_eq!(
            format_summary(2, 2, true).as_deref(),
            Some("2 个后台任务、2 个子智能体运行中")
        );
    }

    #[test]
    fn cache_is_scoped_to_the_current_thread() {
        let mut footer = BackgroundTaskFooter::new("thread-a");
        assert_eq!(
            footer.summary("thread-a", false, || (1, 0)).as_deref(),
            Some("1 background terminal running")
        );
        assert_eq!(
            footer.summary("thread-a", false, || (9, 0)).as_deref(),
            Some("1 background terminal running")
        );
        assert_eq!(
            footer.summary("thread-b", false, || (2, 0)).as_deref(),
            Some("2 background terminals running")
        );
    }
}
