//! Bounded projection of one local thread's owning-agent preset questions.
//!
//! `threads.get` is a read-only, L0 tunnel command.  The cloud composer only
//! needs the owner's quick prompts, never the rest of the agent record.  This
//! module resolves the owning agent through the same access-checked loader chat
//! admission uses and projects only the sanitized `preset_questions` strings.
//!
//! Limits mirror the UI/runtime preset contract (at most 12 entries) plus a
//! per-entry character cap so a stored multi-kilobyte prompt cannot bloat the
//! command frame.  Failures are surfaced as `Result`; the caller degrades them
//! to an empty list so a missing or restricted agent never fails `threads.get`.

use std::collections::HashSet;

use anyhow::Result;

use crate::services::default_agent_protocol::DEFAULT_AGENT_ID_ALIAS;
use crate::services::tools::load_agent_record;
use crate::storage::StorageBackend;

/// Maximum preset questions projected to a remote thread reader.
pub(super) const PRESET_QUESTIONS_MAX: usize = 12;
/// Maximum characters kept for one preset question.
pub(super) const PRESET_QUESTION_MAX_CHARS: usize = 500;

/// Trim, drop blanks, cap length, deduplicate and cap the list count while
/// preserving declaration order.  Deduplication happens after length capping
/// and trimming so two questions that collapse to the same text appear once.
pub(super) fn normalize_preset_questions(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut output = Vec::new();
    for value in raw {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        let bounded = if trimmed.chars().count() > PRESET_QUESTION_MAX_CHARS {
            trimmed
                .chars()
                .take(PRESET_QUESTION_MAX_CHARS)
                .collect::<String>()
                .trim_end()
                .to_string()
        } else {
            trimmed.to_string()
        };
        if bounded.is_empty() || !seen.insert(bounded.clone()) {
            continue;
        }
        output.push(bounded);
        if output.len() >= PRESET_QUESTIONS_MAX {
            break;
        }
    }
    output
}

/// Resolve the preset questions of the thread's owning agent for `user_id`.
///
/// A missing/empty/alias agent id selects the canonical default agent, which
/// `load_agent_record` hydrates from the user's real local record or saved
/// default-agent metadata (and finally built-in defaults).  Any concrete id
/// must also pass the same ownership/shared/access-list check as chat
/// admission.  Unknown, deleted or restricted agents yield `Ok(None)` from the
/// loader and an empty list here.
pub(super) fn load_thread_preset_questions(
    storage: &dyn StorageBackend,
    user_id: &str,
    agent_id: Option<&str>,
) -> Result<Vec<String>> {
    let requested = agent_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_AGENT_ID_ALIAS);
    let Some(record) = load_agent_record(storage, user_id, Some(requested), true)? else {
        return Ok(Vec::new());
    };
    Ok(normalize_preset_questions(&record.preset_questions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_trim_dedupes_and_caps_count() {
        let mut raw = vec!["  alpha  ".to_string(), "".to_string(), "   ".to_string()];
        raw.push("alpha".to_string());
        for index in 0..20 {
            raw.push(format!(" question {index} "));
        }
        let projected = normalize_preset_questions(&raw);
        assert_eq!(projected.len(), PRESET_QUESTIONS_MAX);
        assert_eq!(projected[0], "alpha");
        assert_eq!(projected[1], "question 0");
        assert_eq!(projected[11], "question 10");
    }

    #[test]
    fn caps_each_question_by_chars_not_bytes() {
        let long = "题".repeat(PRESET_QUESTION_MAX_CHARS + 25);
        let projected = normalize_preset_questions(&[long]);
        assert_eq!(projected.len(), 1);
        assert_eq!(
            projected[0].chars().count(),
            PRESET_QUESTION_MAX_CHARS
        );
        assert!(projected[0].chars().all(|ch| ch == '题'));
    }

    #[test]
    fn capping_can_collapse_duplicates() {
        let prefix = "x".repeat(PRESET_QUESTION_MAX_CHARS);
        let first = format!("{prefix}  tail-a");
        let second = format!("{prefix}  tail-b");
        let projected = normalize_preset_questions(&[first, second]);
        assert_eq!(projected, vec![prefix]);
    }
}
