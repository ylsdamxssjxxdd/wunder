//! A parent turn is provenance, not a delivery identity. Independent sends and
//! spawns share a turn; only an explicit dispatch may coalesce completions.
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};

const MAX_RECEIPTS: usize = 8192;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Completion {
    parent: Arc<str>,
    dispatch: bool,
    id: Arc<str>,
}

#[derive(Default)]
struct Receipt {
    finalized: bool,
    enqueued: bool,
    consumed: bool,
}

// These are short-lived, process-local duplicate guards. Durable delivery has
// its own deterministic message id. Keep one bounded entry per logical result.
#[derive(Default)]
struct Receipts {
    entries: HashMap<Completion, Receipt>,
    order: VecDeque<Completion>,
}

static RECEIPTS: LazyLock<Mutex<Receipts>> = LazyLock::new(Default::default);

impl Receipts {
    fn get_or_insert(&mut self, key: &Completion) -> &mut Receipt {
        if !self.entries.contains_key(key) {
            if self.entries.len() >= MAX_RECEIPTS {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                }
            }
            self.order.push_back(key.clone());
        }
        self.entries.entry(key.clone()).or_default()
    }
}

impl Completion {
    pub(super) fn new(parent: &str, dispatch: Option<&str>, run: Option<&str>) -> Option<Self> {
        let dispatch = dispatch.map(str::trim).filter(|id| !id.is_empty());
        let id = dispatch.or(run.map(str::trim).filter(|id| !id.is_empty()))?;
        Some(Self {
            parent: parent.trim().into(),
            dispatch: dispatch.is_some(),
            id: id.into(),
        })
    }

    pub(super) fn message_id(&self) -> String {
        if self.dispatch {
            format!("completion_dispatch_{}", self.id)
        } else {
            format!("completion_{}", self.id)
        }
    }

    pub(super) fn begin_dispatch_finish(&self) -> bool {
        let mut receipts = RECEIPTS.lock().expect("completion receipts poisoned");
        !std::mem::replace(&mut receipts.get_or_insert(self).finalized, true)
    }

    pub(super) fn begin_delivery(&self) -> bool {
        let mut receipts = RECEIPTS.lock().expect("completion receipts poisoned");
        let receipt = receipts.get_or_insert(self);
        !receipt.consumed && !std::mem::replace(&mut receipt.enqueued, true)
    }

    pub(super) fn delivery_failed(&self) {
        if let Some(receipt) = RECEIPTS
            .lock()
            .expect("completion receipts poisoned")
            .entries
            .get_mut(self)
        {
            receipt.enqueued = false;
        }
    }

    pub(super) fn consume(&self) {
        RECEIPTS
            .lock()
            .expect("completion receipts poisoned")
            .get_or_insert(self)
            .consumed = true;
    }

    fn consumed(&self) -> bool {
        RECEIPTS
            .lock()
            .expect("completion receipts poisoned")
            .entries
            .get(self)
            .is_some_and(|r| r.consumed)
    }
}

pub(crate) fn is_auto_wake_consumed(
    parent: &str,
    dispatch: Option<&str>,
    run: Option<&str>,
) -> bool {
    Completion::new(parent, dispatch, run).is_some_and(|key| key.consumed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_coalesces_but_independent_runs_and_parents_do_not() {
        let key = |parent, dispatch, run| Completion::new(parent, dispatch, Some(run)).unwrap();
        let a = key("p", None, "a");
        assert!(a.begin_delivery());
        assert!(!a.begin_delivery());
        assert!(key("p", None, "b").begin_delivery());
        assert!(key("q", None, "a").begin_delivery());
        let batch = key("p", Some("a"), "a");
        assert!(batch.begin_dispatch_finish());
        assert!(batch.begin_delivery());
        assert!(!key("p", Some("a"), "b").begin_delivery());
        a.delivery_failed();
        assert!(a.begin_delivery());
        a.delivery_failed();
        a.consume();
        assert!(!a.begin_delivery());
    }
}
