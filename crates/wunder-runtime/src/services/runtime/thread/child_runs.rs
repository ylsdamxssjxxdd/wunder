//! Active child executions, including runs which have not registered with the monitor yet.
use anyhow::{bail, Result};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default)]
pub(crate) struct ChildRuns {
    entries: Mutex<HashMap<String, Entry>>,
}

#[derive(Debug)]
struct Entry {
    ancestors: Vec<String>,
    token: CancellationToken,
    delivery: CancellationToken,
    identity: Arc<()>,
    executing: bool,
}

#[derive(Debug)]
pub(crate) struct ChildRunGuard {
    registry: Arc<ChildRuns>,
    session_id: String,
    pub(crate) token: CancellationToken,
    pub(crate) delivery: CancellationToken,
    identity: Arc<()>,
}

impl ChildRuns {
    pub(crate) fn register(
        self: &Arc<Self>,
        session_id: &str,
        parent: &str,
    ) -> Result<ChildRunGuard> {
        self.register_with_ancestors(session_id, parent, &[])
    }

    pub(crate) fn register_with_ancestors(
        self: &Arc<Self>,
        session_id: &str,
        parent: &str,
        durable_ancestors: &[String],
    ) -> Result<ChildRunGuard> {
        let mut entries = self.entries.lock();
        // A child has one active execution. Reuse is allowed only after it settles.
        if entries.get(session_id).is_some_and(|entry| entry.executing) {
            bail!("child session is still running; wait for it to settle before sending again");
        }
        if entries.len() >= 8192 {
            bail!("too many active child runs");
        }
        if entries
            .get(parent)
            .is_some_and(|entry| entry.token.is_cancelled())
        {
            bail!("parent run was interrupted");
        }
        // A stop cancels execution and its receipt. A deadline stops only execution.
        let delivery = CancellationToken::new();
        let token = delivery.child_token();
        let identity = Arc::new(());
        let mut ancestors = entries
            .get(parent)
            .map(|entry| entry.ancestors.clone())
            .unwrap_or_default();
        if ancestors.len() >= 32 {
            bail!("child run nesting exceeds 32 levels");
        }
        ancestors.push(parent.to_string());
        for ancestor in durable_ancestors {
            if !ancestors.contains(ancestor) {
                ancestors.push(ancestor.clone());
            }
        }
        if ancestors.len() > 32 || ancestors.iter().any(|ancestor| ancestor == session_id) {
            bail!("invalid or excessively deep child run ancestry");
        }
        if ancestors.iter().any(|ancestor| {
            entries
                .get(ancestor)
                .is_some_and(|entry| entry.token.is_cancelled())
        }) {
            bail!("ancestor run was interrupted");
        }
        if let Some(previous) = entries.insert(
            session_id.to_string(),
            Entry {
                ancestors,
                token: token.clone(),
                delivery: delivery.clone(),
                identity: identity.clone(),
                executing: true,
            },
        ) {
            // Reassignment consumes any delayed wake-up from the previous task.
            previous.delivery.cancel();
        }
        Ok(ChildRunGuard {
            registry: self.clone(),
            session_id: session_id.to_string(),
            token,
            delivery,
            identity,
        })
    }

    pub(crate) fn cancel_tree(&self, root: &str) -> usize {
        let entries = self.entries.lock();
        let mut count = 0;
        for (id, entry) in entries.iter() {
            // Completed intermediate runs must not detach their background descendants.
            if id == root || entry.ancestors.iter().any(|parent| parent == root) {
                count += 1;
                entry.delivery.cancel();
            }
        }
        count
    }

    pub(crate) fn is_cancelled(&self, session_id: &str) -> bool {
        self.entries
            .lock()
            .get(session_id)
            .is_some_and(|entry| entry.token.is_cancelled())
    }

    /// 仍有子运行在执行的祖先线程。线程状态用它表达「主轮次已结束，但后台
    /// 子智能体还在跑」；已 settle 的条目（executing=false）不算。
    pub(crate) fn running_parents(&self) -> HashSet<String> {
        let entries = self.entries.lock();
        entries
            .values()
            .filter(|entry| entry.executing)
            .flat_map(|entry| entry.ancestors.iter().cloned())
            .collect()
    }

    /// 该线程自己或其下任意一层是否还有执行中的子运行。
    pub(crate) fn has_running_descendant(&self, session_id: &str) -> bool {
        let entries = self.entries.lock();
        entries.values().any(|entry| {
            entry.executing
                && entry
                    .ancestors
                    .iter()
                    .any(|ancestor| ancestor == session_id)
        })
    }

    /// 该线程自己或其下任意一层仍在执行的子运行数量。供状态栏计数展示。
    pub(crate) fn running_descendant_count(&self, session_id: &str) -> usize {
        let entries = self.entries.lock();
        entries
            .values()
            .filter(|entry| {
                entry.executing
                    && entry
                        .ancestors
                        .iter()
                        .any(|ancestor| ancestor == session_id)
            })
            .count()
    }

    pub(crate) fn token(&self, session_id: &str) -> Option<CancellationToken> {
        self.entries
            .lock()
            .get(session_id)
            .map(|entry| entry.token.clone())
    }
}

impl ChildRunGuard {
    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Cancel the work, but retain the right to deliver its own deadline
    /// receipt. Descendants have no independent right to wake this run.
    pub(crate) fn expire(&self) {
        let entries = self.registry.entries.lock();
        if !entries
            .get(&self.session_id)
            .is_some_and(|entry| entry.executing && Arc::ptr_eq(&entry.identity, &self.identity))
        {
            return;
        }
        self.token.cancel();
        for entry in entries.values() {
            if entry.ancestors.contains(&self.session_id) {
                entry.delivery.cancel();
            }
        }
    }

    pub(crate) fn settle(&self) {
        if let Some(entry) = self.registry.entries.lock().get_mut(&self.session_id) {
            if Arc::ptr_eq(&entry.identity, &self.identity) {
                entry.executing = false;
            }
        }
    }
}

impl Drop for ChildRunGuard {
    fn drop(&mut self) {
        let mut entries = self.registry.entries.lock();
        if entries
            .get(&self.session_id)
            .is_some_and(|entry| Arc::ptr_eq(&entry.identity, &self.identity))
        {
            entries.remove(&self.session_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_stops_descendants_but_only_parent_stop_revokes_the_receipt() {
        let registry = Arc::new(ChildRuns::default());
        let child = registry.register("child", "parent").unwrap();
        let nested = registry.register("nested", "child").unwrap();
        let sibling = registry.register("sibling", "parent").unwrap();
        child.expire();
        assert!(registry.is_cancelled("child"));
        assert!(nested.delivery.is_cancelled());
        assert!(nested.token.is_cancelled());
        assert!(!sibling.token.is_cancelled());
        assert!(!child.delivery.is_cancelled());
        child.settle();
        assert!(registry.is_cancelled("child"));
        assert!(!child.delivery.is_cancelled());
        registry.cancel_tree("parent");
        assert!(child.delivery.is_cancelled());
        assert!(registry.is_cancelled("child"));
    }

    #[test]
    fn late_deadline_cannot_revive_a_stopped_worker_or_affect_reassignment() {
        let registry = Arc::new(ChildRuns::default());
        let old = registry.register("child", "parent").unwrap();
        registry.cancel_tree("child");
        old.expire();
        assert!(old.delivery.is_cancelled());
        old.settle();
        let new = registry.register("child", "parent").unwrap();
        let nested = registry.register("nested", "child").unwrap();
        old.expire();
        assert!(!new.token.is_cancelled());
        assert!(!nested.token.is_cancelled());
    }

    #[test]
    fn cancelled_durable_ancestor_blocks_sibling_dispatch() {
        let registry = Arc::new(ChildRuns::default());
        let ancestor = registry
            .register("fixture-ancestor", "fixture-root")
            .unwrap();
        registry.cancel_tree("fixture-ancestor");
        assert!(registry
            .register_with_ancestors(
                "fixture-worker",
                "fixture-sibling",
                &["fixture-ancestor".into()]
            )
            .is_err());
        assert!(ancestor.token.is_cancelled());
    }

    #[test]
    fn durable_ancestry_respects_depth_and_cycle_boundaries() {
        let registry = Arc::new(ChildRuns::default());
        let ancestors = (0..33)
            .map(|index| format!("fixture-{index}"))
            .collect::<Vec<_>>();
        assert!(registry
            .register_with_ancestors("fixture-worker", "fixture-parent", &ancestors)
            .is_err());
        assert!(registry
            .register_with_ancestors(
                "fixture-worker",
                "fixture-parent",
                &["fixture-worker".into()]
            )
            .is_err());
    }

    #[test]
    fn sibling_dispatch_keeps_unloaded_durable_ancestors_cancellable() {
        let registry = Arc::new(ChildRuns::default());
        let worker = registry
            .register_with_ancestors("nested", "sibling", &["root".into(), "parent".into()])
            .unwrap();
        assert_eq!(registry.cancel_tree("parent"), 1);
        assert!(worker.token.is_cancelled());
        assert!(registry.register("nested", "sibling").is_err());
    }

    #[test]
    fn running_parents_track_only_executing_descendants() {
        let registry = Arc::new(ChildRuns::default());
        let child = registry.register("child", "parent").unwrap();
        let nested = registry.register("nested", "child").unwrap();
        assert!(registry.has_running_descendant("parent"));
        assert!(registry.has_running_descendant("child"));
        assert_eq!(registry.running_descendant_count("parent"), 2);
        assert_eq!(registry.running_descendant_count("child"), 1);
        let parents = registry.running_parents();
        assert!(parents.contains("parent"));
        assert!(parents.contains("child"));

        // 更深一层先结束：父线程仍因直接子运行在跑而保持运行中。
        nested.settle();
        assert!(!registry.has_running_descendant("child"));
        assert!(registry.has_running_descendant("parent"));
        assert_eq!(registry.running_descendant_count("parent"), 1);
        assert_eq!(registry.running_descendant_count("child"), 0);
        let parents = registry.running_parents();
        assert_eq!(parents.len(), 1);
        assert!(parents.contains("parent"));

        drop(child);
        assert!(!registry.has_running_descendant("parent"));
        assert_eq!(registry.running_descendant_count("parent"), 0);
        assert!(registry.running_parents().is_empty());
    }

    #[test]
    fn child_reassignment_invalidates_old_wake_without_releasing_new_run() {
        let registry = Arc::new(ChildRuns::default());
        let previous = registry.register("child", "parent").unwrap();
        previous.settle();
        let next = registry.register("child", "parent").unwrap();
        assert!(previous.token.is_cancelled());
        drop(previous);
        assert_eq!(registry.cancel_tree("parent"), 1);
        assert!(next.token.is_cancelled());
    }

    #[test]
    fn child_cancellation_keeps_ancestry_after_intermediate_run_finishes() {
        let registry = Arc::new(ChildRuns::default());
        let child = registry.register("child", "parent").unwrap();
        let nested = registry.register("nested", "child").unwrap();
        drop(child);
        assert_eq!(registry.cancel_tree("parent"), 1);
        assert!(nested.token.is_cancelled());
    }

    #[test]
    fn cancellation_covers_pending_nested_runs_and_allows_later_reuse() {
        let registry = Arc::new(ChildRuns::default());
        let child = registry.register("child", "parent").unwrap();
        let nested = registry.register("nested", "child").unwrap();
        let unrelated = registry.register("other", "other_parent").unwrap();
        assert_eq!(registry.cancel_tree("parent"), 2);
        assert!(child.token.is_cancelled());
        assert!(nested.token.is_cancelled());
        assert!(!unrelated.token.is_cancelled());
        assert!(registry.register("late", "child").is_err());
        assert!(registry.register("child", "parent").is_err());
        drop(nested);
        drop(child);
        let resumed = registry.register("child", "parent").unwrap();
        assert!(!resumed.token.is_cancelled());
        assert_eq!(registry.cancel_tree("parent"), 1);
    }
}
