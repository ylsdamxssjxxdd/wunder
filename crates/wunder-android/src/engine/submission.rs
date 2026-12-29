use super::Shared;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use wunder_desktop::{NativeDesktop, NativeQueueTurn};

#[derive(Default)]
pub(crate) struct SubmissionTracker {
    next_id: u64,
    pending: BTreeMap<u64, String>,
}

impl SubmissionTracker {
    pub(crate) fn reserve(&mut self, session: &str, active_id: u64, interject: bool) -> u64 {
        self.next_id = self.next_id.max(active_id).wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let id = self.next_id;
        if interject {
            self.pending.insert(id, session.to_owned());
        }
        id
    }

    pub(crate) fn pending_for(&self, session: &str) -> bool {
        self.pending.values().any(|owner| owner == session)
    }

    pub(crate) fn finish(&mut self, stream_id: u64) -> bool {
        self.pending.remove(&stream_id).is_some()
    }

    pub(crate) fn activate(
        &mut self,
        stream_id: u64,
        session: &str,
        visible_session: &str,
        active_id: u64,
    ) -> bool {
        if self.pending.remove(&stream_id).is_none() {
            return false;
        }
        visible_session == session && stream_id > active_id
    }
}

pub(crate) fn activate_interjection(
    shared: &Arc<Mutex<Shared>>,
    session: &str,
    stream_id: u64,
    started_at: Instant,
) -> bool {
    let Ok(mut state) = shared.lock() else {
        return false;
    };
    let visible = state.session_id.clone();
    let active_id = state.live_stream_id;
    let claim = state
        .submissions
        .activate(stream_id, session, &visible, active_id);
    if claim {
        state.live_stream_id = stream_id;
        state.live_session = session.to_owned();
        state.turn_started = Some(started_at);
        state.stopping = false;
        if !state.plan.steps.is_empty() && !state.plan.running {
            state.plan.running = true;
            state.plan_rev = state.plan_rev.wrapping_add(1);
        }
    }
    claim
}

fn engine_queue_id<'a>(rows: &'a [NativeQueueTurn], client_message_id: &str) -> Option<&'a str> {
    rows.iter()
        .find(|row| row.client_message_id == client_message_id)
        .map(|row| row.queue_id.as_str())
        .filter(|id| !id.is_empty())
}

pub(crate) fn promote_interjection(
    desktop: &NativeDesktop,
    session: &str,
    client_message_id: &str,
) -> Result<bool, String> {
    let rows = desktop
        .list_queue_turns(session)
        .map_err(|error| error.to_string())?;
    let Some(queue_id) = engine_queue_id(&rows, client_message_id) else {
        return Ok(false);
    };
    desktop
        .interject_queue_turn(session, queue_id)
        .map_err(|error| error.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue_row(queue_id: &str, client_message_id: &str) -> NativeQueueTurn {
        NativeQueueTurn {
            queue_id: queue_id.into(),
            root_turn_id: format!("root-{queue_id}"),
            content: "message".into(),
            attachment_count: 0,
            position: 0,
            priority: 0,
            client_message_id: client_message_id.into(),
        }
    }

    #[test]
    fn interjection_resolves_the_engine_task_id_instead_of_the_client_id() {
        let rows = vec![
            queue_row("task-first", "native-send-android-1"),
            queue_row("task-second", "native-send-android-2"),
        ];
        assert_eq!(
            engine_queue_id(&rows, "native-send-android-2"),
            Some("task-second")
        );
        assert_eq!(engine_queue_id(&rows, "native-send-android-3"), None);
        assert_ne!(
            engine_queue_id(&rows, "native-send-android-1"),
            Some("native-send-android-1")
        );
    }

    #[test]
    fn consecutive_interjections_stay_pending_until_their_own_execution_starts() {
        let mut submissions = SubmissionTracker::default();
        let first = submissions.reserve("s", 1, true);
        let second = submissions.reserve("s", 1, true);
        assert_eq!((first, second), (2, 3));
        assert!(submissions.pending_for("s"));
        assert!(!submissions.pending_for("other"));
        assert!(submissions.activate(first, "s", "s", 1));
        assert!(submissions.pending_for("s"));
        assert!(submissions.activate(second, "s", "s", first));
        assert!(!submissions.pending_for("s"));
    }

    #[test]
    fn an_older_execution_cannot_take_the_live_slot_from_a_newer_interjection() {
        let mut submissions = SubmissionTracker::default();
        let first = submissions.reserve("s", 1, true);
        let second = submissions.reserve("s", first, true);
        assert!(submissions.activate(second, "s", "s", first));
        assert!(!submissions.activate(first, "s", "s", second));
        assert!(!submissions.pending_for("s"));
    }

    #[test]
    fn a_parked_interjection_finishing_without_activation_releases_only_itself() {
        let mut submissions = SubmissionTracker::default();
        let first = submissions.reserve("s", 1, true);
        let second = submissions.reserve("s", 1, true);
        assert!(submissions.finish(first));
        assert!(submissions.pending_for("s"));
        assert!(submissions.finish(second));
        assert!(!submissions.pending_for("s"));
        assert!(!submissions.finish(second));
    }

    #[test]
    fn queued_interjection_keeps_the_current_live_turn_until_execution_starts() {
        use crate::project::LiveTurn;
        use serde_json::json;

        let mut current = LiveTurn::new("current".into());
        current.root_id = "root-current".into();
        current.answer = "partial".into();
        current.phase = "outputting".into();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stream_id = {
            let mut state = shared.lock().unwrap();
            state.session_id = "s".into();
            state.live_session = "s".into();
            state.live_stream_id = 1;
            state.live_root = current.root_id.clone();
            state.live_rows = current.rows();
            state.generating = true;
            state.submissions.reserve("s", 1, true)
        };
        let mut interjection = LiveTurn::new("interjection".into());
        super::super::apply_event(
            &mut interjection,
            &json!({"event":"native_execution_status","data":{"status":"queued"}}),
        );
        super::super::publish_live(&shared, "s", stream_id, &mut interjection);
        {
            let state = shared.lock().unwrap();
            assert_eq!(state.live_stream_id, 1);
            assert_eq!(state.live_root, "root-current");
            assert!(state.live_rows.iter().any(|row| row.text == "current"));
            assert!(!state.live_rows.iter().any(|row| row.text == "interjection"));
            assert!(state.submissions.pending_for("s"));
        }

        super::super::apply_event(
            &mut interjection,
            &json!({"event":"native_execution_started","data":{
                "root_turn_id":"root-interjection","turn_id":"execution-interjection"
            }}),
        );
        assert!(activate_interjection(
            &shared,
            "s",
            stream_id,
            interjection.started_at
        ));
        super::super::publish_live(&shared, "s", stream_id, &mut interjection);
        let state = shared.lock().unwrap();
        assert_eq!(state.live_stream_id, stream_id);
        assert_eq!(state.live_root, "root-interjection");
        assert!(state.live_rows.iter().any(|row| row.text == "interjection"));
        assert!(!state.submissions.pending_for("s"));
    }
}
