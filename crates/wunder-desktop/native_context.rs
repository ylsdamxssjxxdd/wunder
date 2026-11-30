//! Context occupancy is independent from billing and cumulative output tokens.
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::sync::Arc;
use wunder_server::{blocking, state::AppState};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NativeContextUsage {
    pub used: Option<f64>,
    pub capacity: Option<f64>,
    /// True once this thread's model context has been replaced by a compaction
    /// summary. The composer paints its gauge red from then on so the user can
    /// tell a compacted thread from a fresh one at a glance.
    pub compacted: bool,
}

/// The compaction that replaced this thread's history, as the engine recorded
/// it. This is the display record, not the summary body: the excerpt is short
/// on purpose and the whole text has its own read (`compaction_summary_text`).
#[derive(Clone, Debug, Default)]
pub struct NativeCompaction {
    /// What the replaced history held; 0 when the record does not know.
    pub before_tokens: i64,
    /// The engine's estimate of the summary's own size; 0 unknown.
    pub after_estimate_tokens: i64,
    /// Rows the compaction folded away, -1 when unknown.
    pub source_users: i64,
    pub source_assistants: i64,
    pub source_tools: i64,
    /// One or two short excerpts of the real tasks; empty when unknown.
    pub source_preview: String,
    /// First characters of the summary, already stripped of a bare heading.
    pub summary_preview: String,
    /// Whether a summary body exists to open.
    pub has_summary: bool,
}

impl NativeCompaction {
    fn from_display(display: wunder_server::context_window::CompactionDisplay) -> Self {
        Self {
            before_tokens: display.before_tokens,
            after_estimate_tokens: display.after_estimate_tokens,
            source_users: display.source_users,
            source_assistants: display.source_assistants,
            source_tools: display.source_tools,
            source_preview: display.source_preview,
            summary_preview: display.summary_preview,
            has_summary: display.has_summary,
        }
    }
}

/// The composition of the thread's last outgoing request, as the engine
/// recorded it at the request gate. Empty parts mean this thread never sent a
/// request yet; the shells then show the window without a breakdown.
#[derive(Clone, Debug, Default)]
pub struct NativeContextWindow {
    pub model: String,
    pub provider: String,
    /// The model's context window, 0 when unknown.
    pub window: i64,
    pub tokens: i64,
    /// True when `tokens` is the vendor's count rather than a local estimate.
    pub measured: bool,
    pub turns: i64,
    pub parts: Vec<wunder_server::context_window::ContextPart>,
    /// The compaction behind this request, read in the same database call as
    /// the parts so the card never asks again per group.
    pub compaction: Option<NativeCompaction>,
}

impl super::NativeDesktop {
    /// Used/capacity for one thread, independent of billing totals. The
    /// Android shell reads this after opening a thread, switching models and
    /// settling a turn so the brain gauge survives process restarts.
    pub fn context_usage(&self, session: &str) -> Result<NativeContextUsage> {
        self.runtime
            .block_on(snapshot(self.state(), self.user_id(), session))
    }

    /// The text of one row in the thread's last request. Memory only, so this
    /// is deliberately synchronous and never touches the database.
    pub fn context_text(
        &self,
        session: &str,
        slot: i32,
        tag: &str,
        name: &str,
        count: i64,
    ) -> Option<String> {
        self.state()
            .workspace
            .context_text(self.user_id(), session, slot, tag, name, count)
    }

    /// One row's words plus the calls it made, labels only. Same memory-only
    /// contract as [`Self::context_text`]: the row's tool arguments are not in
    /// it, so a shell never carries them into the window by opening a row.
    pub fn context_item_detail(
        &self,
        session: &str,
        slot: i32,
        tag: &str,
        name: &str,
        count: i64,
    ) -> Option<wunder_server::context_window::ContextItemDetail> {
        self.state().workspace.context_item_detail(
            self.user_id(),
            session,
            slot,
            tag,
            name,
            count,
        )
    }

    /// The arguments of one tool call, read by key when the user opens it. The
    /// key belongs to one recorded request: a stale row resolves to nothing
    /// rather than to another call's arguments.
    pub fn context_call_text(&self, session: &str, key: &str) -> Option<String> {
        self.state()
            .workspace
            .context_call_text(self.user_id(), session, key)
    }

    /// What the thread's last request was made of. The context card is opened
    /// from the composer's model trigger, so this has to answer for a thread
    /// that has never sent anything (window only) as well as for one that has.
    pub fn context_window(&self, session: &str) -> Result<NativeContextWindow> {
        self.runtime.block_on(async {
            let state = self.state();
            let user = self.user_id().to_string();
            let target = session.to_string();
            let db = state.clone();
            let owner = user.clone();
            let thread = target.clone();
            // One database turn reads both the request composition and its
            // compaction record: the card paints them together, so a second
            // read per group (or per hover) would only add latency.
            let (recorded, compaction) = blocking::run_db("native.context.window", move || {
                db.user_store
                    .get_chat_session(&owner, &thread)?
                    .ok_or_else(|| anyhow!("chat session not found"))?;
                Ok((
                    db.workspace.load_session_context_window(&owner, &thread),
                    db.workspace.load_compaction_display(&owner, &thread),
                ))
            })
            .await?;
            let compaction = compaction.map(NativeCompaction::from_display);
            let capacity = wunder_server::api::chat::native_chat_context_capacity(
                &state, &user, &target,
            )
            .await?
            .map(i64::from)
            .unwrap_or(0);
            Ok(match recorded {
                Some(recorded) => NativeContextWindow {
                    model: recorded.model,
                    provider: recorded.provider,
                    window: if recorded.window > 0 {
                        recorded.window
                    } else {
                        capacity
                    },
                    tokens: recorded.tokens,
                    measured: recorded.measured,
                    turns: recorded.turns,
                    parts: recorded.parts,
                    compaction,
                },
                None => NativeContextWindow {
                    window: capacity,
                    compaction,
                    ..Default::default()
                },
            })
        })
    }

    /// The whole summary body of the thread's confirmed compaction. Read on
    /// demand, never with the overview: the card shows an excerpt and opens
    /// this only when the user asks for it.
    pub fn compaction_summary_text(&self, session: &str) -> Option<String> {
        let db = self.state().clone();
        let owner = self.user_id().to_string();
        let target = session.to_string();
        self.runtime
            .block_on(async move {
                blocking::run_db("native.compaction.summary", move || {
                    Ok(db
                        .workspace
                        .load_compaction_summary_text(&owner, &target))
                })
                .await
            })
            .ok()
            .flatten()
            .filter(|text| !text.trim().is_empty())
    }
}

impl NativeContextUsage {
    /// Normalize current runtime events and persisted message stats.
    /// Never fall back to billing totals or prompt estimates.
    pub fn from_value(value: &Value) -> Self {
        // 占用只认正数读数。任何一次请求的提示词至少包含系统提示与工具定义，
        // 所以 0（或字段缺失）只说明「这一帧没带测量值」，不说明「上下文是空的」：
        // 以前把它当成读数，一轮结束的最后几帧就会把输入区的大脑液位清空，
        // 并一直停在那里，直到下一次发消息重新带回真实占用。
        fn positive(value: &Value, keys: &[&str]) -> Option<f64> {
            keys.iter()
                .filter_map(|key| value.get(*key))
                .find_map(|value| {
                    value
                        .as_f64()
                        .or_else(|| value.as_str()?.parse().ok())
                        .filter(|value| value.is_finite() && *value > 0.0)
                })
        }
        // 事件负载的层数取决于来源：桌面流是 `{event, data: {session_id, data: 负载}}`，
        // 线程观察者拿到的已经是 `{session_id, data: 负载}`，而部分调用方直接给负载。
        // 先取两层，再退回一层，才能保证 context_usage/round_usage 这类只走流的
        // 帧不会因为少剥了一层而被整个忽略。
        let payload = if value.get("event").or_else(|| value.get("type")).is_some() {
            value
                .get("data")
                .and_then(|frame| frame.get("data"))
                .or_else(|| value.get("data"))
                .unwrap_or(value)
        } else {
            value.get("data").unwrap_or(value)
        };
        let stats = payload
            .get("stats")
            .or_else(|| payload.get("message_stats"))
            .or_else(|| payload.pointer("/meta/message_stats"))
            .unwrap_or(payload);
        let nested = stats
            .get("context_usage")
            .or_else(|| stats.get("contextUsage"));
        let used_keys = [
            "context_occupancy_tokens",
            "contextOccupancyTokens",
            "context_tokens",
            "contextTokens",
            // 部分事件（如 llm_output）只在顶层带这次请求的提示词总量，
            // 没有占用字段；它是同一个口径，可以作为最后的补充读数。
            "request_context_tokens",
            "requestContextTokens",
        ];
        let capacity_keys = [
            "max_context",
            "maxContext",
            "context_max_tokens",
            "contextMaxTokens",
            "context_total_tokens",
            "contextTotalTokens",
            "context_window_tokens",
            "context_limit",
            "max_context_tokens",
        ];
        // 负载自身的读数优先于派生统计块：`final` 顶层的占用是本轮实测的总量，
        // 而它的 message_stats 过去只记未缓存的输入份额（缓存命中时接近 0），
        // 由统计块抢答就会把液位压到看不见。
        let used = positive(payload, &used_keys)
            .or_else(|| positive(stats, &used_keys))
            .or_else(|| nested.and_then(|usage| positive(usage, &used_keys)));
        let capacity = positive(payload, &capacity_keys)
            .or_else(|| positive(stats, &capacity_keys))
            .or_else(|| nested.and_then(|usage| positive(usage, &capacity_keys)))
            .filter(|value| *value > 0.0);
        Self {
            used,
            capacity,
            compacted: false,
        }
    }
}

pub(super) async fn snapshot(
    state: &Arc<AppState>,
    user: &str,
    session: &str,
) -> Result<NativeContextUsage> {
    let db = state.clone();
    let owner = user.to_owned();
    let target = session.to_owned();
    let used = blocking::run_db("native.context.snapshot", move || {
        db.user_store
            .get_chat_session(&owner, &target)?
            .ok_or_else(|| anyhow!("chat session not found"))?;
        Ok(db.workspace.load_session_context_tokens(&owner, &target))
    })
    .await?;
    let db = state.clone();
    let owner = user.to_owned();
    let target = session.to_owned();
    let compacted = blocking::run_db("native.context.compacted", move || {
        Ok(db.workspace.load_session_compacted(&owner, &target))
    })
    .await
    .unwrap_or(false);
    let capacity = wunder_server::api::chat::native_chat_context_capacity(state, user, session)
        .await?
        .map(f64::from);
    Ok(NativeContextUsage {
        // Zero means "never counted by the provider" — a fresh thread, or the
        // history that a compaction just replaced. Reporting it as an occupancy
        // drew 0 / max on the gauge while the real prompt already held the
        // system prompt and every tool definition, so the shells show "unknown"
        // until the first request publishes a measurement.
        used: (used > 0).then_some(used as f64),
        capacity,
        compacted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn runtime_occupancy_uses_max_context_and_ignores_zero_occupancy() {
        let usage = NativeContextUsage::from_value(
            &json!({"data":{"context_occupancy_tokens":2400,"max_context":8000}}),
        );
        assert_eq!(
            usage,
            NativeContextUsage {
                used: Some(2400.0),
                capacity: Some(8000.0),
                compacted: false
            }
        );
        // 0 只表示这一帧没测量（如刚压缩完的历史），不是「上下文空了」；
        // 分母仍然可用。
        let zero = NativeContextUsage::from_value(&json!({"context_tokens":0,"max_context":8000}));
        assert_eq!(zero.used, None);
        assert_eq!(zero.capacity, Some(8000.0));
    }

    #[test]
    fn desktop_stream_final_prefers_the_measured_occupancy_over_uncached_stats() {
        // 桌面流把引擎负载多包了一层传输信封；final 顶层的占用是本轮实测的
        // 总提示词，而 message_stats 只记未缓存的输入份额。缓存命中时后者
        // 接近 0，曾把收尾后的大脑液位压空。
        let usage = NativeContextUsage::from_value(&json!({
            "event": "final",
            "data": {
                "session_id": "s",
                "data": {
                    "context_occupancy_tokens": 95451,
                    "message_stats": {"context_occupancy_tokens": 219}
                }
            }
        }));
        assert_eq!(usage.used, Some(95451.0));
    }

    #[test]
    fn desktop_stream_context_usage_survives_the_transport_wrapper() {
        let usage = NativeContextUsage::from_value(&json!({
            "event": "context_usage",
            "data": {
                "session_id": "s",
                "data": {
                    "context_tokens": 0,
                    "context_occupancy_tokens": 95451,
                    "max_context": 400000
                }
            }
        }));
        assert_eq!(usage.used, Some(95451.0));
        assert_eq!(usage.capacity, Some(400000.0));
    }

    #[test]
    fn llm_output_falls_back_to_the_request_prompt_size() {
        // llm_output 顶层没有占用字段，只有这次请求的提示词总量；使用它的
        // 旧记录也不该把液位读空。
        let usage = NativeContextUsage::from_value(&json!({
            "event": "llm_output",
            "data": {
                "session_id": "s",
                "data": {"request_context_tokens": 95451, "message_stats": {}}
            }
        }));
        assert_eq!(usage.used, Some(95451.0));
    }

    #[test]
    fn frames_without_a_measurement_leave_the_gauge_alone() {
        // provider 没给用量时 token_usage 会带 0；它不能覆盖已经显示的液位。
        let usage = NativeContextUsage::from_value(&json!({
            "event": "token_usage",
            "data": {
                "session_id": "s",
                "data": {"input_tokens": 0, "context_occupancy_tokens": 0, "total_tokens": 12}
            }
        }));
        assert_eq!(usage, NativeContextUsage::default());
    }
    #[test]
    fn unobserved_zero_yields_to_the_measured_request_projection() {
        // The pre-request frame of a fresh or freshly compacted thread carries
        // no provider count, only the measured outgoing request: reading the
        // zero instead drew an empty gauge over a prompt that already held the
        // system prompt and the tool definitions.
        let usage = NativeContextUsage::from_value(&json!({
            "context_tokens": 0,
            "context_occupancy_tokens": 13000,
            "context_usage_source": "request_projection",
            "max_context": 400000
        }));
        assert_eq!(usage.used, Some(13000.0));
        assert_eq!(usage.capacity, Some(400000.0));
    }
    #[test]
    fn persisted_aliases_and_numeric_strings_do_not_use_billing_totals() {
        let usage = NativeContextUsage::from_value(
            &json!({"stats":{"contextUsage":{"contextOccupancyTokens":"3200","context_max_tokens":16000},"total_tokens":99999}}),
        );
        assert_eq!(
            usage,
            NativeContextUsage {
                used: Some(3200.0),
                capacity: Some(16000.0),
                compacted: false
            }
        );
        assert_eq!(
            NativeContextUsage::from_value(
                &json!({"usage":{"prompt_tokens":900,"total_tokens":1000}})
            ),
            NativeContextUsage::default()
        );
    }
}
