mod policy;

use crate::config::Config;
use crate::config_store::ConfigStore;
use crate::core::long_task;
use crate::core::{blocking, runtime_metrics};
use crate::i18n;
use crate::orchestrator::Orchestrator;
use crate::schemas::WunderRequest;
use crate::services::agent_execution::{
    apply_tool_overrides, finalize_tool_names, resolve_agent_tool_defaults, resolve_chat_model_name,
};
use crate::services::cron_schedule::{
    normalize_every_ms, parse_schedule_text, validate_cron_expr, validate_message, validate_name,
    validate_schedule_at, ParsedScheduleText, MIN_EVERY_MS,
};
use crate::skills::SkillRegistry;
use crate::storage::{
    ChatSessionRecord, CronJobRecord, CronRunRecord, StorageBackend, UserAccountRecord,
    UserAgentRecord,
};
use crate::user_access::{compute_allowed_tool_names, is_agent_allowed, UserToolContext};
use crate::user_store::UserStore;
use crate::user_tools::UserToolManager;
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use cron::Schedule;
use serde::{de::Error as _, Deserialize, Deserializer};
use serde_json::{json, Value};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Notify, RwLock};
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tokio_stream::StreamExt;
use tracing::{error, info};
use uuid::Uuid;

use self::policy::{compute_error_backoff_ms, compute_scheduler_sleep_ms};

/// `spawned_by` marker on the private thread of an isolated scheduled run.
const CRON_SPAWNED_BY: &str = "cron";

pub(crate) const ADD_JOB_ID_HINT: &str =
    "Omit job_id when creating a schedule. Use the returned job.job_id to manage it.";

/// Config-override key carrying the job id of a scheduled delivery.
pub(crate) const CRON_JOB_ID_OVERRIDE: &str = "__cron_job_id";

/// Transcript meta for a scheduler-originated turn. A scheduled delivery is
/// never a goal round, so callers may use this as the turn's whole meta.
pub(crate) fn scheduled_turn_meta(overrides: Option<&Value>) -> Option<Value> {
    overrides
        .and_then(|value| value.get(CRON_JOB_ID_OVERRIDE))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| json!({"type": "scheduled", "job_id": id}))
}

async fn run_cron_db<T, F>(label: &'static str, task: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    blocking::run_db(label, task).await
}

const DEFAULT_SESSION_TITLE: &str = "新会话";
const SUMMARY_MAX_CHARS: usize = 200;
const DEFAULT_MAX_CONSECUTIVE_FAILURES: usize = 5;
const AUTO_DISABLED_REASON_MAX_CHARS: usize = 240;
const MIN_CRON_LEASE_TTL_MS: u64 = 5_000;
const MIN_CRON_LEASE_HEARTBEAT_MS: u64 = 1_000;

type NormalizedSchedule = (
    String,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<String>,
);

#[derive(Debug, Clone)]
struct CronSessionRouting {
    run_session_id: String,
    deliver_session_id: String,
    parent_session_id: Option<String>,
}

#[derive(Clone, Default)]
pub struct CronWakeSignal {
    notify: Arc<Notify>,
}

impl CronWakeSignal {
    pub fn new() -> Self {
        Self {
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn notify(&self) {
        self.notify.notify_one();
    }

    async fn wait(&self) {
        self.notify.notified().await;
    }
}

#[derive(Debug, Deserialize, Clone)]
pub struct CronActionRequest {
    pub action: String,
    #[serde(default)]
    pub job: Option<CronJobInput>,
}

/// Accept booleans emitted by strict schemas as well as string booleans from
/// older clients and model tool calls (for example, `"False"`).
fn deserialize_optional_boolish<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Null => Ok(None),
        Value::Bool(value) => Ok(Some(value)),
        Value::String(value) => match value.trim().to_ascii_lowercase().as_str() {
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            _ => Err(D::Error::custom(
                "expected a boolean or 'true'/'false' string",
            )),
        },
        _ => Err(D::Error::custom(
            "expected a boolean or 'true'/'false' string",
        )),
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_cron_action(
    config: Config,
    storage: Arc<dyn StorageBackend>,
    orchestrator: Option<Arc<Orchestrator>>,
    wake_signal: Option<CronWakeSignal>,
    user_store: Arc<UserStore>,
    user_tool_manager: Arc<UserToolManager>,
    skills: Arc<RwLock<SkillRegistry>>,
    user_id: &str,
    session_id: Option<&str>,
    agent_id: Option<&str>,
    payload: CronActionRequest,
) -> Result<Value> {
    let action = payload.action.trim().to_lowercase();
    // A disabled worker may still accept explicitly disabled records. This lets
    // clients define schedules before enabling the worker, without creating a
    // task that can unexpectedly execute while the worker is off.
    if !config.cron.enabled {
        match action.as_str() {
            "add" | "update" if payload.job.as_ref().and_then(|job| job.enabled) == Some(false) => {
            }
            "add" | "update" | "enable" | "run" => {
                return Err(anyhow!("Scheduled task execution is disabled (cron.enabled=false); add/update requires enabled=false."));
            }
            _ => {}
        }
    }
    let scoped_agent_id = if payload
        .job
        .as_ref()
        .is_some_and(|job| job.workspace_id.is_some())
    {
        None
    } else {
        resolve_scoped_agent_id(agent_id, payload.job.as_ref())
    };
    let now = now_ts();
    match action.as_str() {
        "status" => {
            let global_running = {
                let storage = storage.clone();
                run_cron_db("cron.status.count_running", move || {
                    storage.count_running_cron_jobs(now)
                })
                .await?
            };
            let global_next_run_at = {
                let storage = storage.clone();
                run_cron_db("cron.status.next_run_at", move || {
                    storage.get_next_cron_run_at(now)
                })
                .await?
            };
            let summary = {
                let storage = storage.clone();
                let cleaned_user = user_id.trim().to_string();
                let agent_id = scoped_agent_id.clone();
                run_cron_db("cron.status.summarize_user_jobs", move || {
                    storage.summarize_cron_jobs(&cleaned_user, agent_id.as_deref(), now)
                })
                .await?
            };
            Ok(json!({
                "action": "status",
                "scheduler": {
                    "enabled": config.cron.enabled,
                    "poll_interval_ms": config.cron.poll_interval_ms,
                    "max_idle_sleep_ms": config.cron.max_idle_sleep_ms,
                    "max_concurrent_runs": config.cron.max_concurrent_runs,
                    "idle_retry_ms": config.cron.idle_retry_ms,
                    "max_busy_wait_ms": config.cron.max_busy_wait_ms,
                    "max_consecutive_failures": config.cron.max_consecutive_failures,
                    "lease_ttl_ms": effective_cron_lease_ttl_ms(&config),
                    "lease_heartbeat_ms": effective_cron_lease_heartbeat_ms(&config),
                    "running_jobs": global_running,
                    "next_run_at": global_next_run_at,
                    "next_run_at_text": format_ts(global_next_run_at),
                    "now": now,
                    "now_text": format_ts(Some(now)),
                },
                "user_jobs": {
                    "total": summary.total,
                    "enabled": summary.enabled,
                    "running": summary.running,
                    "next_run_at": summary.next_run_at,
                    "next_run_at_text": format_ts(summary.next_run_at),
                }
            }))
        }
        "list" => {
            list_cron_jobs_page(
                storage,
                user_id,
                scoped_agent_id.as_deref(),
                200,
                0,
                config.cron.enabled,
            )
            .await
        }
        "get" => {
            let job_id = payload
                .job
                .as_ref()
                .and_then(|job| job.job_id.as_deref())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("job_id required"))?;
            let storage = storage.clone();
            let cleaned_user = user_id.trim().to_string();
            let cleaned_job = job_id.to_string();
            let job = run_cron_db("cron.action.get_job", move || {
                storage.get_cron_job(&cleaned_user, &cleaned_job)
            })
            .await?;
            let Some(job) = job else {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            };
            if !cron_job_matches_agent_scope(&job, scoped_agent_id.as_deref()) {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            }
            Ok(json!({ "action": "get", "job": cron_job_to_value(&job) }))
        }
        "add" => {
            let mut input = payload.job.ok_or_else(|| anyhow!("job required"))?;
            if input.job_id.is_some() {
                return Err(anyhow!(ADD_JOB_ID_HINT));
            }
            let requested_session_id = input
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let dedupe_key = input
                .dedupe_key
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| value.to_string());
            let existing = if let Some(key) = dedupe_key.as_ref() {
                let storage = storage.clone();
                let cleaned_user = user_id.trim().to_string();
                let key = key.clone();
                run_cron_db("cron.action.get_job_by_dedupe", move || {
                    storage.get_cron_job_by_dedupe_key(&cleaned_user, &key)
                })
                .await?
                .filter(|record| cron_job_matches_agent_scope(record, scoped_agent_id.as_deref()))
            } else {
                None
            };
            let workspace_session = prepare_cron_workspace(
                storage.clone(),
                user_id,
                &mut input,
                existing.as_ref().map(|record| record.session_id.as_str()),
                now,
            )
            .await?;
            let explicit_session_id = requested_session_id.or_else(|| {
                session_id
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            });
            let (job_session_id, pending_session) = if let Some(session) = workspace_session {
                (session.session_id.clone(), Some(session))
            } else if input.workspace_id.is_some() {
                let session_id = input
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| anyhow!(i18n::t("error.session_not_found")))?;
                (session_id, None)
            } else if let Some(session_id) = explicit_session_id {
                // An explicitly supplied thread id is honoured verbatim; it is
                // never replaced with another thread or resolved by recency.
                (session_id, None)
            } else if let Some(existing) = existing.as_ref() {
                (existing.session_id.clone(), None)
            } else {
                let session = build_dedicated_cron_session(
                    user_id,
                    scoped_agent_id.as_deref(),
                    None,
                    input.name.as_deref(),
                    now,
                );
                let session_id = session.session_id.clone();
                (session_id, Some(session))
            };
            if let Some(mut record) = existing {
                let expected = record.clone();
                if input.workspace_id.is_some() {
                    record.agent_id = None;
                }
                apply_job_patch(
                    &mut record,
                    &input,
                    job_session_id.as_str(),
                    scoped_agent_id.as_deref(),
                    now,
                    true,
                )?;
                if let Some(session) = pending_session {
                    let storage = storage.clone();
                    run_cron_db("cron.action.dedupe_workspace_session", move || {
                        storage.upsert_chat_session(&session)
                    })
                    .await?;
                }
                let storage = storage.clone();
                let record_clone = record.clone();
                run_cron_db("cron.action.upsert_job", move || {
                    if !storage.compare_and_swap_cron_job(&expected, Some(&record_clone), None)? {
                        return Err(anyhow!("Scheduled task changed; reload and retry."));
                    }
                    Ok(())
                })
                .await?;
                if let Some(signal) = wake_signal.clone() {
                    signal.notify();
                }
                return Ok(json!({
                    "action": "update",
                    "job": cron_job_to_value(&record),
                    "deduped": true
                }));
            }
            let record = build_job_record(
                user_id,
                job_session_id.as_str(),
                scoped_agent_id.as_deref(),
                now,
                input,
            )?;
            if let Some(session) = pending_session {
                let storage = storage.clone();
                run_cron_db("cron.action.create_workspace_session", move || {
                    storage.upsert_chat_session(&session)
                })
                .await?;
            }
            let storage = storage.clone();
            let record_clone = record.clone();
            run_cron_db("cron.action.upsert_job", move || {
                storage.upsert_cron_job(&record_clone)
            })
            .await?;
            if let Some(signal) = wake_signal.clone() {
                signal.notify();
            }
            Ok(json!({ "action": "add", "job": cron_job_to_value(&record) }))
        }
        "update" => {
            let mut input = payload.job.ok_or_else(|| anyhow!("job required"))?;
            let requested_session_id = input
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let job_id = input
                .job_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("job_id required"))?;
            let cleaned_user = user_id.trim().to_string();
            let cleaned_job = job_id.to_string();
            let existing = {
                let storage = storage.clone();
                run_cron_db("cron.action.update.get_job", move || {
                    storage.get_cron_job(&cleaned_user, &cleaned_job)
                })
                .await?
            };
            let Some(mut record) = existing else {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            };
            let expected = record.clone();
            if !cron_job_matches_agent_scope(&record, scoped_agent_id.as_deref()) {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            }
            let mut pending_session = prepare_cron_workspace(
                storage.clone(),
                user_id,
                &mut input,
                Some(&record.session_id),
                now,
            )
            .await?;
            if input.workspace_id.is_some() {
                record.agent_id = None;
            }
            let effective_agent_id = if input.workspace_id.is_some() {
                None
            } else {
                scoped_agent_id
                    .clone()
                    .or_else(|| normalize_agent_id(record.agent_id.as_deref()))
            };
            let prepared_session_id = pending_session
                .as_ref()
                .map(|session| session.session_id.clone());
            let job_session_id = if let Some(session_id) = prepared_session_id {
                session_id
            } else if input.workspace_id.is_some() {
                input
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| anyhow!(i18n::t("error.session_not_found")))?
            } else if let Some(session_id) = requested_session_id {
                // An explicitly supplied thread id is honoured verbatim; it is
                // never replaced with another thread or resolved by recency.
                session_id
            } else {
                match validate_cron_bound_session(
                    storage.clone(),
                    user_id,
                    &record.session_id,
                    effective_agent_id.as_deref(),
                )
                .await?
                {
                    Some(bound) => bound.session_id,
                    None => {
                        // Legacy jobs could carry a fabricated or archived thread.
                        // Editing without an explicit id rebinds a real task thread.
                        let session = build_dedicated_cron_session(
                            user_id,
                            effective_agent_id.as_deref(),
                            None,
                            input.name.as_deref().or(record.name.as_deref()),
                            now,
                        );
                        let session_id = session.session_id.clone();
                        pending_session = Some(session);
                        session_id
                    }
                }
            };
            apply_job_patch(
                &mut record,
                &input,
                job_session_id.as_str(),
                scoped_agent_id.as_deref(),
                now,
                false,
            )?;
            if let Some(session) = pending_session {
                let storage = storage.clone();
                run_cron_db("cron.action.update_workspace_session", move || {
                    storage.upsert_chat_session(&session)
                })
                .await?;
            }
            let storage = storage.clone();
            let record_clone = record.clone();
            run_cron_db("cron.action.upsert_job", move || {
                if !storage.compare_and_swap_cron_job(&expected, Some(&record_clone), None)? {
                    return Err(anyhow!("Scheduled task changed; reload and retry."));
                }
                Ok(())
            })
            .await?;
            if let Some(signal) = wake_signal.clone() {
                signal.notify();
            }
            Ok(json!({ "action": "update", "job": cron_job_to_value(&record) }))
        }
        "enable" | "disable" => {
            let job_id = payload
                .job
                .as_ref()
                .and_then(|job| job.job_id.as_deref())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("job_id required"))?;
            let cleaned_user = user_id.trim().to_string();
            let cleaned_job = job_id.to_string();
            let existing = {
                let storage = storage.clone();
                run_cron_db("cron.action.toggle.get_job", move || {
                    storage.get_cron_job(&cleaned_user, &cleaned_job)
                })
                .await?
            };
            let Some(mut record) = existing else {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            };
            let expected = record.clone();
            if !cron_job_matches_agent_scope(&record, scoped_agent_id.as_deref()) {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            }
            record.enabled = action == "enable";
            if record.enabled {
                record.consecutive_failures = 0;
                record.auto_disabled_reason = None;
                record.next_run_at = compute_next_run_at(
                    &record.schedule_kind,
                    record.schedule_at.as_deref(),
                    record.schedule_every_ms,
                    record.schedule_cron.as_deref(),
                    record.schedule_tz.as_deref(),
                    record.created_at,
                    now,
                );
            } else {
                record.next_run_at = None;
            }
            record.updated_at = now;
            let storage = storage.clone();
            let record_clone = record.clone();
            run_cron_db("cron.action.upsert_job", move || {
                if !storage.compare_and_swap_cron_job(&expected, Some(&record_clone), None)? {
                    return Err(anyhow!("Scheduled task changed; reload and retry."));
                }
                Ok(())
            })
            .await?;
            if let Some(signal) = wake_signal.clone() {
                signal.notify();
            }
            Ok(json!({ "action": action, "job": cron_job_to_value(&record) }))
        }
        "remove" => {
            let job_id = payload
                .job
                .as_ref()
                .and_then(|job| job.job_id.as_deref())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("job_id required"))?;
            let cleaned_user = user_id.trim().to_string();
            let cleaned_job = job_id.to_string();
            let existing = {
                let storage = storage.clone();
                let lookup_user = cleaned_user.clone();
                let lookup_job = cleaned_job.clone();
                run_cron_db("cron.action.lookup_job", move || {
                    storage.get_cron_job(&lookup_user, &lookup_job)
                })
                .await?
            };
            let Some(record) = existing else {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            };
            if !cron_job_matches_agent_scope(&record, scoped_agent_id.as_deref()) {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            }
            let storage = storage.clone();
            let removed = run_cron_db("cron.action.delete_job", move || {
                storage.delete_cron_job(&cleaned_user, &cleaned_job)
            })
            .await?;
            if removed > 0 {
                if let Some(signal) = wake_signal.clone() {
                    signal.notify();
                }
            }
            Ok(json!({ "action": "remove", "removed": removed > 0 }))
        }
        "run" => {
            let job_id = payload
                .job
                .as_ref()
                .and_then(|job| job.job_id.as_deref())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("job_id required"))?;
            let cleaned_user = user_id.trim().to_string();
            let cleaned_job = job_id.to_string();
            let existing = {
                let storage = storage.clone();
                run_cron_db("cron.action.run.get_job", move || {
                    storage.get_cron_job(&cleaned_user, &cleaned_job)
                })
                .await?
            };
            let Some(mut record) = existing else {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            };
            let expected = record.clone();
            if !cron_job_matches_agent_scope(&record, scoped_agent_id.as_deref()) {
                return Err(anyhow!(i18n::t("error.task_not_found")));
            }

            if cron_job_is_running(&record, now) {
                return Ok(json!({
                    "action": "run",
                    "queued": false,
                    "reason": "running",
                    "job": cron_job_to_value(&record)
                }));
            }
            let orchestrator = orchestrator
                .ok_or_else(|| anyhow!("task runtime is unavailable; job was not started"))?;
            let manual_runner_id = format!("manual_{}", Uuid::new_v4().simple());
            let manual_run_token = Uuid::new_v4().simple().to_string();
            assign_cron_job_lease(
                &mut record,
                manual_runner_id,
                manual_run_token,
                now,
                cron_lease_expires_at(&config, now),
            );
            record.updated_at = now;
            let record_for_upsert = record.clone();
            let record_for_response = record.clone();
            let storage_for_upsert = storage.clone();
            let claimed = run_cron_db("cron.action.run.claim_job", move || {
                storage_for_upsert.compare_and_swap_cron_job(
                    &expected,
                    Some(&record_for_upsert),
                    None,
                )
            })
            .await?;
            if !claimed {
                return Err(anyhow!("Scheduled task changed; reload and retry."));
            }
            if let Some(signal) = wake_signal.clone() {
                signal.notify();
            }
            let runtime = CronRuntime::from_parts(
                config,
                storage.clone(),
                orchestrator,
                wake_signal.clone().unwrap_or_default(),
                user_store,
                user_tool_manager,
                skills,
            );
            let handle = tokio::runtime::Handle::current();
            let _handle = long_task::spawn("cron.manual.execute", async move {
                let _ = blocking::run_external("cron.action.run.execute_manual", move || {
                    handle.block_on(runtime.execute_job(record, "manual"));
                    Ok(())
                })
                .await;
            });
            Ok(json!({
                "action": "run",
                "queued": true,
                "resolved_session_id": record_for_response.session_id,
                "delivery_session_id": record_for_response.session_id,
                "job": cron_job_to_value(&record_for_response)
            }))
        }
        _ => Err(anyhow!("unsupported action: {}", payload.action)),
    }
}

pub async fn list_cron_jobs_page(
    storage: Arc<dyn StorageBackend>,
    user_id: &str,
    agent_id: Option<&str>,
    limit: i64,
    offset: i64,
    scheduler_enabled: bool,
) -> Result<Value> {
    let user_id = user_id.trim().to_string();
    let agent_id = normalize_agent_id(agent_id);
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);
    run_cron_db("cron.list.page", move || {
        let mut jobs = storage.list_cron_jobs_page(&user_id, true, agent_id.as_deref(), limit + 1, offset)?;
        let has_more = jobs.len() > limit as usize;
        jobs.truncate(limit as usize);
        let sessions = jobs.iter().map(|job| job.session_id.clone()).collect::<Vec<_>>();
        let bindings = storage.cron_workspace_bindings(&user_id, &sessions)?;
        let items = jobs.iter().map(|job| {
            let mut item = cron_job_to_value(job);
            item["workspace_id"] = json!(bindings.get(&job.session_id).cloned().flatten().unwrap_or_else(|| "__cloud__".to_string()));
            item
        }).collect::<Vec<_>>();
        Ok(json!({"action": "list", "jobs": items, "has_more": has_more, "limit": limit, "offset": offset, "scheduler": {"enabled": scheduler_enabled}}))
    }).await
}

pub async fn list_cron_runs(
    storage: Arc<dyn StorageBackend>,
    user_id: &str,
    job_id: &str,
    scoped_agent_id: Option<&str>,
    limit: i64,
) -> Result<Value> {
    let cleaned_user = user_id.trim().to_string();
    let cleaned_job = job_id.trim().to_string();
    let safe_limit = limit.clamp(1, 200);
    let existing = {
        let storage = storage.clone();
        let cleaned_user = cleaned_user.clone();
        let cleaned_job = cleaned_job.clone();
        run_cron_db("cron.runs.get_job", move || {
            storage.get_cron_job(&cleaned_user, &cleaned_job)
        })
        .await?
    };
    let Some(record) = existing else {
        return Err(anyhow!(i18n::t("error.task_not_found")));
    };
    if !cron_job_matches_agent_scope(&record, scoped_agent_id) {
        return Err(anyhow!(i18n::t("error.task_not_found")));
    }
    let storage = storage.clone();
    let runs = {
        let job_id = cleaned_job.clone();
        run_cron_db("cron.runs.list", move || {
            storage.list_cron_runs(&cleaned_user, &job_id, safe_limit)
        })
        .await?
    };
    let items = runs.iter().map(cron_run_to_value).collect::<Vec<_>>();
    Ok(json!({ "job_id": cleaned_job, "runs": items }))
}

fn build_job_record(
    user_id: &str,
    session_id: &str,
    agent_id: Option<&str>,
    now: f64,
    input: CronJobInput,
) -> Result<CronJobRecord> {
    let (schedule_kind, schedule_at, schedule_every_ms, schedule_cron, schedule_tz) =
        normalize_schedule_input_with_text(
            input.schedule.as_ref(),
            input.schedule_text.as_deref(),
            now,
        )?;
    let payload = input.payload.unwrap_or(Value::Null);
    let message = extract_payload_message(Some(&payload))
        .ok_or_else(|| anyhow!("payload.message required"))?;
    validate_message(&message)?;
    let enabled = input.enabled.unwrap_or(true);
    // A one-shot job is useless once it fired, so it defaults to self-deleting.
    let delete_after_run = input
        .delete_after_run
        .unwrap_or(schedule_kind.as_str() == "at");
    let session_target = normalize_session_target(input.session.as_deref());
    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string())
        .or_else(|| extract_payload_message(Some(&payload)).map(|value| truncate_text(&value, 24)));
    if let Some(name) = name.as_deref() {
        validate_name(name)?;
    }
    validate_schedule_fields(
        &schedule_kind,
        schedule_at.as_deref(),
        schedule_every_ms,
        schedule_cron.as_deref(),
        now,
    )?;
    let dedupe_key = input
        .dedupe_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string());
    let job_id = Uuid::new_v4().simple().to_string();
    let next_run_at = if enabled {
        compute_next_run_at(
            &schedule_kind,
            schedule_at.as_deref(),
            schedule_every_ms,
            schedule_cron.as_deref(),
            schedule_tz.as_deref(),
            now,
            now,
        )
    } else {
        None
    };
    Ok(CronJobRecord {
        job_id,
        user_id: user_id.to_string(),
        session_id: session_id.to_string(),
        agent_id: agent_id.map(|value| value.to_string()),
        name,
        session_target,
        payload,
        deliver: input.deliver,
        enabled,
        delete_after_run,
        schedule_kind,
        schedule_at,
        schedule_every_ms,
        schedule_cron,
        schedule_tz,
        dedupe_key,
        next_run_at,
        running_at: None,
        runner_id: None,
        run_token: None,
        heartbeat_at: None,
        lease_expires_at: None,
        last_run_at: None,
        last_status: None,
        last_error: None,
        consecutive_failures: 0,
        auto_disabled_reason: None,
        created_at: now,
        updated_at: now,
    })
}

fn apply_job_patch(
    record: &mut CronJobRecord,
    input: &CronJobInput,
    session_id: &str,
    agent_id: Option<&str>,
    now: f64,
    allow_missing_payload: bool,
) -> Result<()> {
    let mut schedule_changed = false;
    if let Some(name) = input.name.as_deref() {
        let trimmed = name.trim();
        record.name = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    record.session_id = session_id.to_string();
    if let Some(agent_id) = agent_id {
        record.agent_id = Some(agent_id.to_string());
    } else if input.agent_id.is_some() {
        record.agent_id = input
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.to_string());
    }
    if let Some(session_target) = input.session.as_deref() {
        record.session_target = normalize_session_target(Some(session_target));
    }
    if let Some(payload) = input.payload.as_ref() {
        record.payload = payload.clone();
    }
    if let Some(message) = extract_payload_message(Some(&record.payload)) {
        validate_message(&message)?;
    } else if !allow_missing_payload {
        return Err(anyhow!("payload.message required"));
    }
    if let Some(deliver) = input.deliver.as_ref() {
        record.deliver = Some(deliver.clone());
    }
    if let Some(enabled) = input.enabled {
        record.enabled = enabled;
        if enabled {
            record.consecutive_failures = 0;
            record.auto_disabled_reason = None;
        }
    }
    if let Some(delete_after_run) = input.delete_after_run {
        record.delete_after_run = delete_after_run;
    }
    if let Some(dedupe_key) = input.dedupe_key.as_deref() {
        let trimmed = dedupe_key.trim();
        record.dedupe_key = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    if let Some(schedule) = input.schedule.as_ref() {
        let (kind, at, every, cron, tz) = normalize_schedule_input(schedule)?;
        record.schedule_kind = kind;
        record.schedule_at = at;
        record.schedule_every_ms = every;
        record.schedule_cron = cron;
        record.schedule_tz = tz;
        schedule_changed = true;
    } else if let Some(schedule_text) = input.schedule_text.as_deref() {
        let (kind, at, every, cron, tz) =
            normalize_schedule_input_with_text(None, Some(schedule_text), now)?;
        record.schedule_kind = kind;
        record.schedule_at = at;
        record.schedule_every_ms = every;
        record.schedule_cron = cron;
        record.schedule_tz = tz;
        schedule_changed = true;
    }
    if let Some(name) = record.name.as_deref() {
        validate_name(name)?;
    }
    if schedule_changed {
        validate_schedule_fields(
            &record.schedule_kind,
            record.schedule_at.as_deref(),
            record.schedule_every_ms,
            record.schedule_cron.as_deref(),
            now,
        )?;
    }
    record.updated_at = now;
    if record.enabled {
        record.next_run_at = compute_next_run_at(
            &record.schedule_kind,
            record.schedule_at.as_deref(),
            record.schedule_every_ms,
            record.schedule_cron.as_deref(),
            record.schedule_tz.as_deref(),
            record.created_at,
            now,
        );
    } else {
        record.next_run_at = None;
    }
    Ok(())
}

fn normalize_schedule_input(schedule: &CronScheduleInput) -> Result<NormalizedSchedule> {
    let kind = schedule.kind.trim().to_lowercase();
    match kind.as_str() {
        "at" => {
            let at = schedule
                .at
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("schedule.at required"))?;
            if parse_rfc3339(at).is_none() {
                return Err(anyhow!("invalid schedule.at"));
            }
            Ok((kind, Some(at.to_string()), None, None, None))
        }
        "every" => {
            let raw_every_ms = schedule.every_ms.unwrap_or(MIN_EVERY_MS);
            let every_ms = normalize_every_ms(raw_every_ms)?;
            let start_at = schedule
                .at
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(start_at) = start_at {
                if parse_rfc3339(start_at).is_none() {
                    return Err(anyhow!("invalid schedule.at"));
                }
            }
            Ok((
                kind,
                start_at.map(|value| value.to_string()),
                Some(every_ms),
                None,
                None,
            ))
        }
        "cron" => {
            let expr = schedule
                .cron
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("schedule.cron required"))?;
            validate_cron_expr(expr)?;
            let _ = normalize_cron_expr(expr)?;
            let tz = schedule
                .tz
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| value.to_string());
            if tz
                .as_deref()
                .is_some_and(|value| Tz::from_str(value).is_err())
            {
                return Err(anyhow!("invalid schedule.tz"));
            }
            Ok((kind, None, None, Some(expr.to_string()), tz))
        }
        _ => Err(anyhow!("unsupported schedule kind")),
    }
}

fn normalize_schedule_input_with_text(
    schedule: Option<&CronScheduleInput>,
    schedule_text: Option<&str>,
    now: f64,
) -> Result<NormalizedSchedule> {
    if let Some(schedule) = schedule {
        return normalize_schedule_input(schedule);
    }
    let text = schedule_text
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("schedule required"))?;
    let parsed = parse_schedule_text(text)?;
    match parsed {
        ParsedScheduleText::EveryMs(ms) => {
            let every_ms = normalize_every_ms(ms)?;
            Ok(("every".to_string(), None, Some(every_ms), None, None))
        }
        ParsedScheduleText::Cron(expr) => {
            validate_cron_expr(&expr)?;
            Ok(("cron".to_string(), None, None, Some(expr), None))
        }
        // An absolute time already carries its own instant; nothing is anchored
        // to "now", so a re-created job keeps the same wall-clock time.
        ParsedScheduleText::At(at) => Ok(("at".to_string(), Some(at), None, None, None)),
        // A relative delay is anchored once, at creation, so the job fires at a
        // fixed instant and never drifts with scheduler wake-ups.
        ParsedScheduleText::AfterMs(ms) => {
            let at_ms = ((now * 1000.0) as i64).saturating_add(ms);
            let at = DateTime::<Utc>::from_timestamp_millis(at_ms)
                .ok_or_else(|| anyhow!("invalid schedule delay"))?
                .to_rfc3339();
            Ok(("at".to_string(), Some(at), None, None, None))
        }
    }
}

fn validate_schedule_fields(
    kind: &str,
    schedule_at: Option<&str>,
    schedule_every_ms: Option<i64>,
    schedule_cron: Option<&str>,
    now: f64,
) -> Result<()> {
    let kind = kind.trim().to_lowercase();
    match kind.as_str() {
        "at" => {
            let at = schedule_at
                .and_then(parse_rfc3339)
                .ok_or_else(|| anyhow!("invalid schedule.at"))?;
            let now_dt = DateTime::<Utc>::from_timestamp_millis((now * 1000.0) as i64)
                .ok_or_else(|| anyhow!("invalid current timestamp"))?;
            if at <= now_dt {
                return Err(anyhow!("schedule.at must be in the future"));
            }
            validate_schedule_at(at, now_dt)?;
        }
        "every" => {
            let raw_every_ms = schedule_every_ms.unwrap_or(MIN_EVERY_MS);
            let _ = normalize_every_ms(raw_every_ms)?;
            if let Some(at) = schedule_at {
                if parse_rfc3339(at).is_none() {
                    return Err(anyhow!("invalid schedule.at"));
                }
            }
        }
        "cron" => {
            let expr = schedule_cron
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("schedule.cron required"))?;
            validate_cron_expr(expr)?;
            let normalized = normalize_cron_expr(expr)?;
            if Schedule::from_str(&normalized).is_err() {
                return Err(anyhow!("invalid schedule.cron"));
            }
        }
        _ => return Err(anyhow!("unsupported schedule kind")),
    }
    Ok(())
}

fn normalize_session_target(input: Option<&str>) -> String {
    let raw = input.unwrap_or("main").trim().to_lowercase();
    if raw == "isolated" {
        "isolated".to_string()
    } else {
        "main".to_string()
    }
}

fn compute_next_run_at(
    kind: &str,
    schedule_at: Option<&str>,
    schedule_every_ms: Option<i64>,
    schedule_cron: Option<&str>,
    schedule_tz: Option<&str>,
    created_at: f64,
    now: f64,
) -> Option<f64> {
    match kind.trim().to_lowercase().as_str() {
        "at" => schedule_at
            .and_then(parse_rfc3339)
            .map(|dt| dt.timestamp_millis() as f64 / 1000.0),
        "every" => {
            let every_ms = schedule_every_ms.unwrap_or(MIN_EVERY_MS).max(MIN_EVERY_MS);
            if every_ms <= 0 {
                return None;
            }
            let anchor_ts = schedule_at
                .and_then(parse_rfc3339)
                .map(|value| value.timestamp_millis() as f64 / 1000.0)
                .unwrap_or(created_at);
            let anchor_ms = (anchor_ts * 1000.0) as i64;
            let now_ms = (now * 1000.0) as i64;
            if now_ms < anchor_ms {
                return Some(anchor_ms as f64 / 1000.0);
            }
            let elapsed = now_ms - anchor_ms;
            let steps = (elapsed / every_ms) + 1;
            let next_ms = anchor_ms + steps * every_ms;
            Some(next_ms as f64 / 1000.0)
        }
        "cron" => compute_next_cron(schedule_cron, schedule_tz, now),
        _ => None,
    }
}

fn compute_next_cron(expr: Option<&str>, tz: Option<&str>, now: f64) -> Option<f64> {
    let expr = expr.and_then(|value| normalize_cron_expr(value).ok())?;
    let schedule = Schedule::from_str(&expr).ok()?;
    let now_ms = (now * 1000.0) as i64;
    let base = DateTime::<Utc>::from_timestamp_millis(now_ms)?;
    if let Some(tz) = tz {
        if let Ok(tz) = Tz::from_str(tz) {
            let base_tz = base.with_timezone(&tz);
            let next = schedule.after(&base_tz).next()?;
            return Some(next.with_timezone(&Utc).timestamp_millis() as f64 / 1000.0);
        }
    }
    let next = schedule.after(&base).next()?;
    Some(next.timestamp_millis() as f64 / 1000.0)
}

fn normalize_cron_expr(expr: &str) -> Result<String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("cron expression empty"));
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() == 5 {
        Ok(format!("0 {trimmed}"))
    } else {
        Ok(trimmed.to_string())
    }
}

fn parse_rfc3339(value: &str) -> Option<DateTime<Utc>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(parsed.with_timezone(&Utc));
    }
    if let Ok(timestamp) = trimmed.parse::<f64>() {
        let ts = if timestamp > 1e12 {
            timestamp as i64
        } else {
            (timestamp * 1000.0) as i64
        };
        return DateTime::<Utc>::from_timestamp_millis(ts);
    }
    None
}

fn extract_payload_message(payload: Option<&Value>) -> Option<String> {
    let payload = payload?;
    match payload {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Object(map) => map
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.to_string()),
        _ => None,
    }
}

fn effective_cron_lease_ttl_ms(config: &Config) -> u64 {
    let configured_ttl = config.cron.lease_ttl_ms.max(MIN_CRON_LEASE_TTL_MS);
    let configured_heartbeat = config
        .cron
        .lease_heartbeat_ms
        .max(MIN_CRON_LEASE_HEARTBEAT_MS);
    configured_ttl.max(configured_heartbeat.saturating_mul(2))
}

fn effective_cron_lease_heartbeat_ms(config: &Config) -> u64 {
    let ttl_ms = effective_cron_lease_ttl_ms(config);
    config
        .cron
        .lease_heartbeat_ms
        .max(MIN_CRON_LEASE_HEARTBEAT_MS)
        .min((ttl_ms / 2).max(MIN_CRON_LEASE_HEARTBEAT_MS))
}

fn cron_lease_expires_at(config: &Config, now: f64) -> f64 {
    now + effective_cron_lease_ttl_ms(config) as f64 / 1000.0
}

fn cron_job_is_running(record: &CronJobRecord, now: f64) -> bool {
    record.running_at.is_some()
        && record
            .lease_expires_at
            .map(|lease_expires_at| lease_expires_at > now)
            .unwrap_or(false)
}

fn clear_cron_job_lease(record: &mut CronJobRecord) {
    record.running_at = None;
    record.runner_id = None;
    record.run_token = None;
    record.heartbeat_at = None;
    record.lease_expires_at = None;
}

fn assign_cron_job_lease(
    record: &mut CronJobRecord,
    runner_id: String,
    run_token: String,
    now: f64,
    lease_expires_at: f64,
) {
    record.running_at = Some(now);
    record.runner_id = Some(runner_id);
    record.run_token = Some(run_token);
    record.heartbeat_at = Some(now);
    record.lease_expires_at = Some(lease_expires_at);
}

fn cron_job_matches_lease(
    record: &CronJobRecord,
    runner_id: Option<&str>,
    run_token: Option<&str>,
) -> bool {
    match (runner_id, run_token) {
        (Some(runner_id), Some(run_token)) => {
            record.runner_id.as_deref() == Some(runner_id)
                && record.run_token.as_deref() == Some(run_token)
        }
        (None, None) => record.runner_id.is_none() && record.run_token.is_none(),
        _ => false,
    }
}

fn cron_job_to_value(record: &CronJobRecord) -> Value {
    let now = now_ts();
    json!({
        "job_id": record.job_id,
        "user_id": record.user_id,
        "session_id": record.session_id,
        "agent_id": record.agent_id,
        "name": record.name,
        "session_target": record.session_target,
        "payload": record.payload,
        "deliver": record.deliver,
        "enabled": record.enabled,
        "delete_after_run": record.delete_after_run,
        "dedupe_key": record.dedupe_key,
        "schedule": {
            "kind": record.schedule_kind,
            "at": record.schedule_at,
            "every_ms": record.schedule_every_ms,
            "cron": record.schedule_cron,
            "tz": record.schedule_tz,
        },
        "next_run_at": record.next_run_at,
        "next_run_at_text": format_ts(record.next_run_at),
        "running": cron_job_is_running(record, now),
        "running_at": record.running_at,
        "running_at_text": format_ts(record.running_at),
        "heartbeat_at": record.heartbeat_at,
        "heartbeat_at_text": format_ts(record.heartbeat_at),
        "lease_expires_at": record.lease_expires_at,
        "lease_expires_at_text": format_ts(record.lease_expires_at),
        "last_run_at": record.last_run_at,
        "last_run_at_text": format_ts(record.last_run_at),
        "last_status": record.last_status,
        "last_error": record.last_error,
        "consecutive_failures": record.consecutive_failures,
        "auto_disabled_reason": record.auto_disabled_reason,
        "created_at": record.created_at,
        "created_at_text": format_ts(Some(record.created_at)),
        "updated_at": record.updated_at,
        "updated_at_text": format_ts(Some(record.updated_at))
    })
}

fn cron_run_to_value(record: &CronRunRecord) -> Value {
    json!({
        "run_id": record.run_id,
        "job_id": record.job_id,
        "user_id": record.user_id,
        "session_id": record.session_id,
        "agent_id": record.agent_id,
        "trigger": record.trigger,
        "status": record.status,
        "summary": record.summary,
        "error": record.error,
        "duration_ms": record.duration_ms,
        "created_at": record.created_at,
        "created_at_text": format_ts(Some(record.created_at))
    })
}

fn format_ts(value: Option<f64>) -> Option<String> {
    let ts = value?;
    let millis = (ts * 1000.0) as i64;
    DateTime::<Utc>::from_timestamp_millis(millis).map(|dt| dt.to_rfc3339())
}

fn normalize_agent_id(agent_id: Option<&str>) -> Option<String> {
    agent_id
        .map(str::trim)
        .filter(|value| {
            !value.is_empty()
                && !value.eq_ignore_ascii_case("__default__")
                && !value.eq_ignore_ascii_case("default")
        })
        .map(|value| value.to_string())
}

async fn prepare_cron_workspace(
    storage: Arc<dyn StorageBackend>,
    user_id: &str,
    input: &mut CronJobInput,
    fallback_session_id: Option<&str>,
    now: f64,
) -> Result<Option<ChatSessionRecord>> {
    let Some(workspace_id) = input.workspace_id.as_deref().map(str::trim) else {
        return Ok(None);
    };
    let workspace_id = workspace_id.to_string();
    let cleaned_user = user_id.to_string();
    let fallback_session_id = fallback_session_id.map(str::to_string);
    let (workspace_id, previous) = run_cron_db("cron.action.resolve_workspace", move || {
        let workspace_id = if workspace_id == "__cloud__" {
            if !storage.list_workspaces(&cleaned_user)?.is_empty() {
                return Err(anyhow!("请选择工作区"));
            }
            None
        } else {
            storage
                .get_workspace(&cleaned_user, &workspace_id)?
                .ok_or_else(|| anyhow!("工作区不存在"))?;
            Some(workspace_id)
        };
        let previous = fallback_session_id
            .map(|session_id| storage.get_chat_session(&cleaned_user, &session_id))
            .transpose()?
            .flatten();
        Ok((workspace_id, previous))
    })
    .await?;
    if let Some(session) = previous {
        if session.workspace_id == workspace_id
            && normalize_agent_id(session.agent_id.as_deref()).is_none()
            && !session.status.eq_ignore_ascii_case("archived")
        {
            input.session_id = Some(session.session_id);
            input.agent_id = None;
            return Ok(None);
        }
    }
    let session =
        build_dedicated_cron_session(user_id, None, workspace_id, input.name.as_deref(), now);
    input.session_id = Some(session.session_id.clone());
    input.agent_id = None;
    Ok(Some(session))
}

fn build_dedicated_cron_session(
    user_id: &str,
    agent_id: Option<&str>,
    workspace_id: Option<String>,
    name: Option<&str>,
    now: f64,
) -> ChatSessionRecord {
    ChatSessionRecord {
        session_id: format!("cron_{}", Uuid::new_v4().simple()),
        user_id: user_id.to_string(),
        title: name
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string()),
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
        last_message_at: now,
        agent_id: agent_id.map(|value| value.to_string()),
        workspace_id,
        tool_overrides: Vec::new(),
        parent_session_id: None,
        parent_message_id: None,
        spawn_label: None,
        spawned_by: None,
    }
}

fn resolve_cron_bound_session(
    storage: &dyn StorageBackend,
    user_id: &str,
    session_id: &str,
    agent_id: Option<&str>,
) -> Result<Option<ChatSessionRecord>> {
    // Jobs bind to a task thread, never to the latest viewed/active agent thread.
    let Some(record) = storage
        .get_chat_session(user_id, session_id.trim())?
        .filter(|record| !record.status.eq_ignore_ascii_case("archived"))
    else {
        return Ok(None);
    };
    if normalize_agent_id(record.agent_id.as_deref()) != normalize_agent_id(agent_id) {
        return Err(anyhow!(
            "scheduled task agent does not match its bound thread"
        ));
    }
    Ok(Some(record))
}

async fn validate_cron_bound_session(
    storage: Arc<dyn StorageBackend>,
    user_id: &str,
    session_id: &str,
    agent_id: Option<&str>,
) -> Result<Option<ChatSessionRecord>> {
    let cleaned_user = user_id.trim().to_string();
    let cleaned_session = session_id.trim().to_string();
    let expected_agent = normalize_agent_id(agent_id);
    run_cron_db("cron.action.validate_session", move || {
        resolve_cron_bound_session(
            storage.as_ref(),
            &cleaned_user,
            &cleaned_session,
            expected_agent.as_deref(),
        )
    })
    .await
}

fn resolve_cron_session_routing(
    storage: &dyn StorageBackend,
    job: &CronJobRecord,
) -> Result<CronSessionRouting> {
    let deliver_session_id = resolve_cron_delivery_session_id(storage, job)?;
    let is_isolated = job.session_target.trim().eq_ignore_ascii_case("isolated");
    let run_session_id = if is_isolated {
        Uuid::new_v4().simple().to_string()
    } else {
        deliver_session_id.clone()
    };
    let parent_session_id = is_isolated.then(|| deliver_session_id.clone());
    Ok(CronSessionRouting {
        run_session_id,
        deliver_session_id,
        parent_session_id,
    })
}

fn resolve_cron_delivery_session_id(
    storage: &dyn StorageBackend,
    job: &CronJobRecord,
) -> Result<String> {
    let record = resolve_cron_bound_session(
        storage,
        &job.user_id,
        &job.session_id,
        job.agent_id.as_deref(),
    )?
    .ok_or_else(|| anyhow!(i18n::t("error.session_not_found")))?;
    Ok(record.session_id)
}

fn resolve_scoped_agent_id(
    request_agent_id: Option<&str>,
    job: Option<&CronJobInput>,
) -> Option<String> {
    normalize_agent_id(request_agent_id)
        .or_else(|| job.and_then(|job| normalize_agent_id(job.agent_id.as_deref())))
}

fn cron_job_matches_agent_scope(record: &CronJobRecord, scoped_agent_id: Option<&str>) -> bool {
    match scoped_agent_id {
        Some(agent_id) => record.agent_id.as_deref() == Some(agent_id),
        None => true,
    }
}

fn resolve_agent_record(
    user_store: &UserStore,
    storage: &dyn StorageBackend,
    user: &UserAccountRecord,
    agent_id: Option<&str>,
) -> Result<UserAgentRecord> {
    let agent_id = normalize_agent_id(agent_id);
    let Some(agent_id) = agent_id else {
        return crate::user_store::build_default_agent_record_from_storage(storage, &user.user_id);
    };
    let record = user_store
        .get_user_agent_by_id(&agent_id)?
        .ok_or_else(|| anyhow!(i18n::t("error.agent_not_found")))?;
    let access = user_store.get_user_agent_access(&user.user_id)?;
    if is_agent_allowed(user, access.as_ref(), &record) {
        Ok(record)
    } else {
        Err(anyhow!(i18n::t("error.agent_not_found")))
    }
}

fn should_auto_title(title: &str) -> bool {
    let cleaned = title.trim();
    cleaned.is_empty() || cleaned == "新会话" || cleaned == "未命名会话"
}

fn build_session_title(content: &str) -> Option<String> {
    let cleaned = content.trim().replace('\n', " ");
    if cleaned.is_empty() {
        return None;
    }
    let mut output = cleaned;
    if output.chars().count() > 20 {
        output = output.chars().take(20).collect::<String>();
        output.push_str("...");
    }
    Some(output)
}

fn build_virtual_user(user_id: &str) -> UserAccountRecord {
    let now = now_ts();
    UserAccountRecord {
        user_id: user_id.to_string(),
        username: user_id.to_string(),
        email: None,
        password_hash: String::new(),
        roles: vec!["user".to_string()],
        status: "active".to_string(),
        access_level: "A".to_string(),
        unit_id: None,
        quota_balance: 0,
        quota_granted_total: 0,
        quota_used_total: 0,
        last_quota_grant_date: None,
        experience_total: 0,
        is_demo: false,
        created_at: now,
        updated_at: now,
        last_login_at: None,
    }
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut output = trimmed.to_string();
    if output.chars().count() > max_chars {
        output = output.chars().take(max_chars).collect::<String>();
        output.push_str("...");
    }
    output
}

fn now_ts() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.0
}

fn read_cron_turn_answer(
    storage: &dyn StorageBackend,
    user: &str,
    session: &str,
    turn: &str,
) -> Result<String> {
    let mut after = -1;
    let mut answer = String::new();
    loop {
        let page = storage
            .get_thread_turn(user, session, turn, after, 100, false)?
            .ok_or_else(|| anyhow!("scheduled turn disappeared"))?;
        for item in page["items"].as_array().into_iter().flatten() {
            if item["turn_id"] == turn && item["kind"] == "assistant_message" {
                if let Some(content) = item.pointer("/payload/content").and_then(Value::as_str) {
                    if !content.is_empty() {
                        answer = content.to_string();
                    }
                }
            }
        }
        if page["has_more"] != true {
            return Ok(answer);
        }
        let next = page["next_after"]
            .as_i64()
            .filter(|next| *next > after)
            .ok_or_else(|| anyhow!("scheduled result cursor did not advance"))?;
        after = next;
    }
}

#[derive(Clone)]
struct CronRuntime {
    config: Config,
    storage: Arc<dyn StorageBackend>,
    orchestrator: Arc<Orchestrator>,
    wake_signal: CronWakeSignal,
    user_store: Arc<UserStore>,
    user_tool_manager: Arc<UserToolManager>,
    skills: Arc<RwLock<SkillRegistry>>,
}

struct CronLeaseHeartbeat {
    stop_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl CronLeaseHeartbeat {
    async fn stop(mut self) {
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
        let _ = self.task.await;
    }
}

impl CronRuntime {
    async fn from_scheduler(scheduler: &CronScheduler) -> Self {
        let config = scheduler.config_store.get().await;
        Self {
            config,
            storage: scheduler.storage.clone(),
            orchestrator: scheduler.orchestrator.clone(),
            wake_signal: scheduler.wake_signal.clone(),
            user_store: scheduler.user_store.clone(),
            user_tool_manager: scheduler.user_tool_manager.clone(),
            skills: scheduler.skills.clone(),
        }
    }

    fn from_parts(
        config: Config,
        storage: Arc<dyn StorageBackend>,
        orchestrator: Arc<Orchestrator>,
        wake_signal: CronWakeSignal,
        user_store: Arc<UserStore>,
        user_tool_manager: Arc<UserToolManager>,
        skills: Arc<RwLock<SkillRegistry>>,
    ) -> Self {
        Self {
            config,
            storage,
            orchestrator,
            wake_signal,
            user_store,
            user_tool_manager,
            skills,
        }
    }

    fn start_lease_heartbeat(&self, job: &CronJobRecord) -> Option<CronLeaseHeartbeat> {
        let runner_id = job.runner_id.clone()?;
        let run_token = job.run_token.clone()?;
        let heartbeat_ms = effective_cron_lease_heartbeat_ms(&self.config);
        let ttl_ms = effective_cron_lease_ttl_ms(&self.config);
        let storage = self.storage.clone();
        let user_id = job.user_id.clone();
        let job_id = job.job_id.clone();
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let task = long_task::spawn("cron.lease.heartbeat", async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    _ = sleep(Duration::from_millis(heartbeat_ms)) => {
                        let heartbeat_at = now_ts();
                        let next_lease_expires_at = heartbeat_at + ttl_ms as f64 / 1000.0;
                        let storage = storage.clone();
                        let user_id = user_id.clone();
                        let job_id = job_id.clone();
                        let runner_id = runner_id.clone();
                        let run_token = run_token.clone();
                        let renewed = run_cron_db("cron.lease.renew", move || {
                            storage.renew_cron_job_lease(
                                &user_id,
                                &job_id,
                                &runner_id,
                                &run_token,
                                heartbeat_at,
                                next_lease_expires_at,
                            )
                        })
                        .await;
                        match renewed {
                            Ok(true) => {}
                            Ok(false) => break,
                            Err(err) => {
                                error!("failed to renew cron job lease: {err}");
                                break;
                            }
                        }
                    }
                }
            }
        });
        Some(CronLeaseHeartbeat {
            stop_tx: Some(stop_tx),
            task,
        })
    }

    async fn execute_job(&self, job: CronJobRecord, trigger: &str) {
        let started = Instant::now();
        let start_ts = now_ts();
        let mut status = "ok".to_string();
        let mut summary = None;
        let mut error_msg = None;
        let lease_heartbeat = self.start_lease_heartbeat(&job);
        let message = extract_payload_message(Some(&job.payload));
        let message = match message {
            Some(text) => text,
            None => {
                status = "skipped".to_string();
                error_msg = Some("payload.message is empty".to_string());
                self.finish_job(
                    job,
                    trigger,
                    &status,
                    &summary,
                    &error_msg,
                    start_ts,
                    started,
                    lease_heartbeat,
                )
                .await;
                return;
            }
        };

        let routing = match self.resolve_session_routing(&job) {
            Ok(routing) => routing,
            Err(err) => {
                status = "error".to_string();
                error_msg = Some(format!("resolve session routing failed: {err}"));
                self.finish_job(
                    job,
                    trigger,
                    &status,
                    &summary,
                    &error_msg,
                    start_ts,
                    started,
                    lease_heartbeat,
                )
                .await;
                return;
            }
        };
        let is_isolated = routing.parent_session_id.is_some();
        // A main-thread timer is an interrupting inbox delivery. Leaving the
        // currently running turn alive would make the timer wait behind the
        // very work that scheduled it, keeping that old bubble running and
        // eventually cancelling both turns. Interrupt before accepting the
        // new scheduled turn; the new turn is then the sole successor.
        if !is_isolated {
            if let Err(err) = self
                .preempt_main_thread_for_scheduled_delivery(&job.user_id, &routing.run_session_id)
                .await
            {
                status = "error".to_string();
                error_msg = Some(format!("preempt bound thread failed: {err}"));
                self.finish_job(
                    job,
                    trigger,
                    &status,
                    &summary,
                    &error_msg,
                    start_ts,
                    started,
                    lease_heartbeat,
                )
                .await;
                return;
            }
        }

        // A delivery into the user's own thread must announce where it came
        // from: an unmarked injected turn is indistinguishable from something
        // the user typed. The private thread of an isolated run is never read
        // by the user, so it keeps the raw text.
        let delivered_message = Self::scheduled_delivery_message(&message, is_isolated);
        let run_result = self
            .run_request_when_idle(
                &job.user_id,
                &routing.run_session_id,
                job.agent_id.as_deref(),
                &delivered_message,
                routing.parent_session_id.as_deref(),
                &job.job_id,
            )
            .await;

        match run_result {
            Ok(response) => {
                // An isolated run keeps its whole trace in its own (hidden)
                // thread. Nothing is injected into the bound thread: a scheduled
                // run must never fabricate a user message there.
                summary = Some(truncate_text(&response.answer, SUMMARY_MAX_CHARS));
            }
            Err(err) => {
                status = "error".to_string();
                error_msg = Some(err.to_string());
            }
        }

        if is_isolated {
            // Success and failure both leave the private thread behind; it has
            // already served its purpose and must not linger in the thread list.
            self.archive_run_thread(&job.user_id, &routing.run_session_id);
        }

        // Execution history links to the real child thread for isolated runs.
        // The stored job binding is reloaded by finish_job and stays unchanged.
        let mut executed_job = job;
        executed_job.session_id = routing.run_session_id;
        self.finish_job(
            executed_job,
            trigger,
            &status,
            &summary,
            &error_msg,
            start_ts,
            started,
            lease_heartbeat,
        )
        .await;
    }

    fn resolve_session_routing(&self, job: &CronJobRecord) -> Result<CronSessionRouting> {
        resolve_cron_session_routing(self.storage.as_ref(), job)
    }

    /// `session=main` means delivery takes precedence over the bound thread's
    /// running turn. It interrupts like a user interjection: queued work stays
    /// durable and is resumed after the delivery, so a timer never deletes a
    /// message the user already sent. Isolated jobs do not use this path.
    async fn preempt_main_thread_for_scheduled_delivery(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<()> {
        let runtime = self
            .orchestrator
            .task_runtime
            .read()
            .upgrade()
            .ok_or_else(|| anyhow!("task runtime is unavailable"))?;
        if runtime
            .is_session_available_for_submit(user_id, session_id)
            .await
        {
            return Ok(());
        }
        let settlement = runtime
            .interrupt_session_for_delivery(user_id, session_id, "scheduled_delivery")
            .await?;
        tracing::info!(
            user_id,
            session_id,
            monitor_cancelled = settlement.monitor_cancelled,
            queued_tasks_cancelled = settlement.queued_tasks_cancelled,
            running_tasks_marked_cancelled = settlement.running_tasks_marked_cancelled,
            "scheduled main-thread delivery preempted prior work"
        );
        Ok(())
    }

    async fn run_request_when_idle(
        &self,
        user_id: &str,
        session_id: &str,
        agent_id: Option<&str>,
        message: &str,
        parent_session_id: Option<&str>,
        job_id: &str,
    ) -> Result<crate::schemas::WunderResponse> {
        let mut request = self
            .build_request(user_id, session_id, agent_id, message, parent_session_id)
            .await?;
        // Tag the delivery so the durable transcript records that this turn was
        // produced by the scheduler, not typed by the user.
        if let Some(map) = request
            .config_overrides
            .get_or_insert_with(|| json!({}))
            .as_object_mut()
        {
            map.insert(CRON_JOB_ID_OVERRIDE.into(), json!(job_id));
        }
        let runtime = self
            .orchestrator
            .task_runtime
            .read()
            .upgrade()
            .ok_or_else(|| anyhow!("task runtime is unavailable"))?;
        // The scheduler can run in test/local profiles where the interactive
        // queue has not yet received a request. Starting is idempotent and
        // ensures this accepted delivery has a consumer.
        runtime.clone().start();
        // One admission, one durable identity. Busy threads enter the normal
        // cancellable queue instead of manufacturing a rejected turn per retry.
        match runtime.submit_scheduled_request(request).await? {
            crate::services::runtime::thread::ThreadSubmitOutcome::Run(request, lease) => {
                let _lease = lease;
                self.run_stream_request(*request).await
            }
            crate::services::runtime::thread::ThreadSubmitOutcome::Queued(info) => {
                // A timer is an interrupting inbox event, not a chat message
                // that waits its turn. Promote it the way a user interjection
                // is promoted so it dispatches ahead of the thread's queued
                // user messages, without cancelling any of them.
                let db = self.storage.clone();
                let promoted_id = info.task_id.clone();
                match run_cron_db("cron.delivery.promote", move || {
                    db.promote_agent_task(&promoted_id, now_ts())
                })
                .await
                {
                    Ok(true) => runtime.wake().await,
                    Ok(false) => tracing::warn!(
                        task_id = info.task_id,
                        "scheduled delivery was no longer promotable"
                    ),
                    Err(err) => tracing::warn!(
                        task_id = info.task_id,
                        error = %err,
                        "promote scheduled delivery failed"
                    ),
                }
                loop {
                    let db = self.storage.clone();
                    let id = info.task_id.clone();
                    let task = run_cron_db("cron.wait.task", move || db.get_agent_task(&id))
                        .await?
                        .ok_or_else(|| anyhow!("scheduled task disappeared"))?;
                    match task.status.as_str() {
                        "success" => {
                            let turn = task
                                .request_payload
                                .pointer("/config_overrides/__thread_log_turn_id")
                                .and_then(Value::as_str)
                                .ok_or_else(|| anyhow!("missing scheduled turn identity"))?;
                            let db = self.storage.clone();
                            let owner = user_id.to_string();
                            let thread = session_id.to_string();
                            let turn = turn.to_string();
                            let answer = run_cron_db("cron.wait.result", move || {
                                read_cron_turn_answer(db.as_ref(), &owner, &thread, &turn)
                            })
                            .await?;
                            return Ok(crate::schemas::WunderResponse {
                                session_id: session_id.to_string(),
                                answer,
                                usage: None,
                                stop_reason: None,
                                uid: None,
                                a2ui: None,
                            });
                        }
                        "failed" | "dead" | "cancelled" => {
                            return Err(anyhow!(
                                "scheduled task {}: {}",
                                task.status,
                                task.last_error.unwrap_or_default()
                            ));
                        }
                        _ => {
                            sleep(Duration::from_millis(
                                self.config.cron.idle_retry_ms.max(200),
                            ))
                            .await
                        }
                    }
                }
            }
        }
    }

    /// The private thread of an isolated run only exists to hold the execution
    /// trail. Once its result has been published into the bound thread, archive
    /// it so the thread list does not collect one dead thread per trigger.
    fn archive_run_thread(&self, user_id: &str, session_id: &str) {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return;
        }
        let Ok(Some(mut record)) = self.user_store.get_chat_session(user_id, session_id) else {
            return;
        };
        if record.status.eq_ignore_ascii_case("archived") {
            return;
        }
        record.status = "archived".to_string();
        record.updated_at = now_ts();
        if let Err(err) = self.user_store.upsert_chat_session(&record) {
            tracing::warn!(
                session_id,
                error = %err,
                "archive scheduled run thread failed"
            );
        }
    }

    /// Delivery text for one scheduled run. A main-thread delivery lands in the
    /// user's own conversation, so it must announce its origin; the private thread
    /// of an isolated run is only a trace and keeps the raw payload text.
    fn scheduled_delivery_message(message: &str, is_isolated: bool) -> String {
        if is_isolated {
            return message.to_string();
        }
        format!("{}\n\n{message}", i18n::t("cron.delivery_prefix"))
    }

    async fn run_stream_request(
        &self,
        request: WunderRequest,
    ) -> Result<crate::schemas::WunderResponse> {
        let session_id = request
            .session_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
        let stream = self.orchestrator.stream(request).await?;
        tokio::pin!(stream);
        let mut answer: Option<String> = None;
        let mut usage: Option<crate::schemas::TokenUsage> = None;
        let mut stop_reason: Option<String> = None;
        let mut error_msg: Option<String> = None;
        while let Some(item) = stream.next().await {
            let event = match item {
                Ok(value) => value,
                Err(_) => continue,
            };
            match event.event.as_str() {
                "final" => {
                    if let Some(payload) = event.data.get("data") {
                        answer = payload
                            .get("answer")
                            .and_then(Value::as_str)
                            .map(|text| text.to_string());
                        usage = payload
                            .get("usage")
                            .cloned()
                            .and_then(|value| serde_json::from_value(value).ok());
                        stop_reason = payload
                            .get("stop_reason")
                            .and_then(Value::as_str)
                            .map(|text| text.to_string());
                    }
                }
                "error" => {
                    if let Some(payload) = event.data.get("data") {
                        if let Some(message) = payload
                            .get("message")
                            .and_then(Value::as_str)
                            .filter(|value| !value.trim().is_empty())
                        {
                            error_msg = Some(message.to_string());
                        } else if let Some(message) = payload
                            .get("error")
                            .and_then(Value::as_str)
                            .filter(|value| !value.trim().is_empty())
                        {
                            error_msg = Some(message.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(message) = error_msg {
            return Err(anyhow!(message));
        }
        let Some(answer) = answer else {
            return Err(anyhow!("stream finished without final response"));
        };
        Ok(crate::schemas::WunderResponse {
            session_id,
            answer,
            usage,
            stop_reason,
            uid: None,
            a2ui: None,
        })
    }

    async fn build_request(
        &self,
        user_id: &str,
        session_id: &str,
        agent_id: Option<&str>,
        content: &str,
        parent_session_id: Option<&str>,
    ) -> Result<WunderRequest> {
        let cleaned_session = session_id.trim();
        if cleaned_session.is_empty() {
            return Err(anyhow!(i18n::t("error.session_not_found")));
        }
        let message = content.trim();
        if message.is_empty() {
            return Err(anyhow!(i18n::t("error.content_required")));
        }
        let now = now_ts();
        let user = self
            .user_store
            .get_user_by_id(user_id)?
            .unwrap_or_else(|| build_virtual_user(user_id));
        let parent = parent_session_id
            .map(|id| self.user_store.get_chat_session(&user.user_id, id))
            .transpose()?
            .flatten();
        let mut record = self
            .user_store
            .get_chat_session(&user.user_id, cleaned_session)?
            .unwrap_or_else(|| ChatSessionRecord {
                session_id: cleaned_session.to_string(),
                user_id: user.user_id.clone(),
                title: DEFAULT_SESSION_TITLE.to_string(),
                status: "active".to_string(),
                created_at: now,
                updated_at: now,
                last_message_at: now,
                agent_id: agent_id.map(|value| value.to_string()),
                workspace_id: parent
                    .as_ref()
                    .and_then(|session| session.workspace_id.clone()),
                tool_overrides: parent
                    .as_ref()
                    .map(|p| p.tool_overrides.clone())
                    .unwrap_or_default(),
                parent_session_id: parent_session_id.map(|value| value.to_string()),
                parent_message_id: None,
                spawn_label: parent_session_id.map(|_| i18n::t("cron.thread_label")),
                spawned_by: parent_session_id.map(|_| CRON_SPAWNED_BY.to_string()),
            });
        if record.agent_id.is_none() {
            record.agent_id = agent_id.map(|value| value.to_string());
        }
        if record.parent_session_id.is_none() && parent_session_id.is_some() {
            record.parent_session_id = parent_session_id.map(|value| value.to_string());
        }
        // Isolated scheduled runs are durable child threads. Mark them on every
        // run so the thread list can separate them from user/model threads.
        if record.parent_session_id.is_some() {
            if record.spawn_label.is_none() {
                record.spawn_label = Some(i18n::t("cron.thread_label"));
            }
            if record.spawned_by.is_none() {
                record.spawned_by = Some(CRON_SPAWNED_BY.to_string());
            }
        }
        if let Some(workspace_id) = record.workspace_id.as_deref() {
            self.storage
                .get_workspace(&user.user_id, workspace_id)?
                .ok_or_else(|| anyhow!("工作区不存在"))?;
        }
        let agent_record = resolve_agent_record(
            &self.user_store,
            self.storage.as_ref(),
            &user,
            record.agent_id.as_deref(),
        )?;
        self.user_store.upsert_chat_session(&record)?;
        let user_context = self.build_user_tool_context(&user.user_id).await;
        let mut allowed = compute_allowed_tool_names(&user, &user_context);
        let defaults = resolve_agent_tool_defaults(Some(&agent_record));
        let overrides = self
            .orchestrator
            .resolve_frozen_session_tool_overrides(&record, Some(&agent_record))
            .await;
        allowed = apply_tool_overrides(allowed, &overrides, &defaults);
        let tool_names = finalize_tool_names(allowed);
        let agent_prompt = Some(&agent_record)
            .map(|record| record.system_prompt.trim().to_string())
            .filter(|value| !value.is_empty());
        let preview_skill = agent_record.preview_skill;
        let approval_mode = crate::services::user_agent_presets::normalize_agent_approval_mode(
            Some(&agent_record.approval_mode),
        );

        if should_auto_title(&record.title) {
            if let Some(title) = build_session_title(message) {
                let _ = self.user_store.update_chat_session_title(
                    &user.user_id,
                    cleaned_session,
                    &title,
                    now,
                );
            }
        }
        let _ = self
            .user_store
            .touch_chat_session(&user.user_id, cleaned_session, now, now);

        Ok(WunderRequest {
            user_id: user.user_id.clone(),
            question: message.to_string(),
            client_message_id: None,
            tool_names,
            skip_tool_calls: false,
            stream: true,
            session_id: Some(cleaned_session.to_string()),
            agent_id: record.agent_id.clone(),
            workspace_container_id: Some(agent_record.sandbox_container_id),
            workspace_id: record.workspace_id.clone(),
            model_name: resolve_chat_model_name(&self.config, Some(&agent_record)),
            language: None,
            config_overrides: Some(json!({"security": {"approval_mode": approval_mode}})),
            agent_prompt,
            preview_skill,
            attachments: None,
            allow_queue: true,
            is_admin: UserStore::is_admin(&user),
            enforce_runtime_queue: true,
            approval_tx: None,
        })
    }

    async fn build_user_tool_context(&self, user_id: &str) -> UserToolContext {
        let skills = self.skills.read().await.clone();
        let bindings = self
            .user_tool_manager
            .build_bindings(&self.config, &skills, user_id);
        let tool_access = self
            .user_store
            .get_user_tool_access(user_id)
            .unwrap_or(None);
        UserToolContext {
            config: self.config.clone(),
            skills,
            bindings,
            tool_access,
            org_units: self.user_store.list_org_units().unwrap_or_default(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_job(
        &self,
        job: CronJobRecord,
        trigger: &str,
        status: &str,
        summary: &Option<String>,
        error_msg: &Option<String>,
        start_ts: f64,
        started: Instant,
        lease_heartbeat: Option<CronLeaseHeartbeat>,
    ) {
        if let Some(lease_heartbeat) = lease_heartbeat {
            lease_heartbeat.stop().await;
        }
        let duration_ms = started.elapsed().as_millis() as i64;
        let now = now_ts();
        let storage = self.storage.clone();
        let job_clone = job.clone();
        let trigger = trigger.to_string();
        let status = status.to_string();
        let summary = summary.clone();
        let error_msg = error_msg.clone();
        let max_consecutive_failures = self.config.cron.max_consecutive_failures.max(1);
        match run_cron_db("cron.runtime.finish_job", move || {
            persist_cron_run_and_update_job_with_limits(
                storage.as_ref(),
                job_clone,
                trigger,
                status,
                summary,
                error_msg,
                start_ts,
                duration_ms,
                now,
                max_consecutive_failures,
            )
        })
        .await
        {
            Ok(()) => {}
            Err(err) => {
                error!("failed to write cron run: {err}");
            }
        }
        self.wake_signal.notify();
    }
}

#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn persist_cron_run_and_update_job(
    storage: &dyn StorageBackend,
    job: CronJobRecord,
    trigger: String,
    status: String,
    summary: Option<String>,
    error_msg: Option<String>,
    start_ts: f64,
    duration_ms: i64,
    now: f64,
) -> Result<()> {
    persist_cron_run_and_update_job_with_limits(
        storage,
        job,
        trigger,
        status,
        summary,
        error_msg,
        start_ts,
        duration_ms,
        now,
        DEFAULT_MAX_CONSECUTIVE_FAILURES,
    )
}

#[allow(clippy::too_many_arguments)]
fn persist_cron_run_and_update_job_with_limits(
    storage: &dyn StorageBackend,
    job: CronJobRecord,
    trigger: String,
    status: String,
    summary: Option<String>,
    error_msg: Option<String>,
    start_ts: f64,
    duration_ms: i64,
    now: f64,
    max_consecutive_failures: usize,
) -> Result<()> {
    for _attempt in 0..8 {
        let Some(mut record) = storage.get_cron_job(&job.user_id, &job.job_id)? else {
            return Ok(());
        };
        if !cron_job_matches_lease(&record, job.runner_id.as_deref(), job.run_token.as_deref()) {
            return Ok(());
        }
        let expected = record.clone();
        let run_record = CronRunRecord {
            run_id: Uuid::new_v4().simple().to_string(),
            job_id: job.job_id.clone(),
            user_id: job.user_id.clone(),
            session_id: Some(job.session_id.clone()),
            agent_id: job.agent_id.clone(),
            trigger: trigger.clone(),
            status: status.clone(),
            summary: summary.clone(),
            error: error_msg.clone(),
            duration_ms,
            created_at: now,
        };
        if record.delete_after_run && status == "ok" {
            if storage.compare_and_swap_cron_job(&expected, None, Some(&run_record))? {
                return Ok(());
            }
            continue;
        }
        let is_ok = status == "ok";
        let is_error = status == "error";
        clear_cron_job_lease(&mut record);
        record.last_run_at = Some(start_ts);
        record.last_status = Some(status.clone());
        record.last_error = error_msg.clone();
        record.updated_at = now;
        if is_ok {
            record.consecutive_failures = 0;
            record.auto_disabled_reason = None;
        } else if is_error {
            record.consecutive_failures = record.consecutive_failures.saturating_add(1);
        }
        let mut next_run_at = None;
        if record.enabled {
            next_run_at = compute_next_run_at(
                &record.schedule_kind,
                record.schedule_at.as_deref(),
                record.schedule_every_ms,
                record.schedule_cron.as_deref(),
                record.schedule_tz.as_deref(),
                record.created_at,
                now,
            );
        }
        if record.schedule_kind.eq_ignore_ascii_case("at") {
            next_run_at = None;
        }
        record.next_run_at = next_run_at;
        if record.schedule_kind.eq_ignore_ascii_case("at") {
            record.enabled = false;
            if !is_ok {
                let reason = record
                    .last_error
                    .as_deref()
                    .unwrap_or("one-shot task failed");
                record.auto_disabled_reason = Some(truncate_text(
                    &format!("one-shot disabled: {reason}"),
                    AUTO_DISABLED_REASON_MAX_CHARS,
                ));
            }
        }
        let max_consecutive_failures = max_consecutive_failures.max(1) as i64;
        if is_error && record.consecutive_failures >= max_consecutive_failures {
            record.enabled = false;
            record.next_run_at = None;
            let reason = record.last_error.as_deref().unwrap_or("unknown error");
            let reason = truncate_text(
                &format!(
                    "auto disabled after {max_consecutive_failures} consecutive failures: {reason}"
                ),
                AUTO_DISABLED_REASON_MAX_CHARS,
            );
            record.auto_disabled_reason = Some(reason);
        } else if is_error && record.enabled {
            let backoff_ms = compute_error_backoff_ms(record.consecutive_failures);
            let backoff_next = now + backoff_ms as f64 / 1000.0;
            record.next_run_at = Some(
                record
                    .next_run_at
                    .map(|next_run_at| next_run_at.max(backoff_next))
                    .unwrap_or(backoff_next),
            );
        }
        if storage.compare_and_swap_cron_job(&expected, Some(&record), Some(&run_record))? {
            return Ok(());
        }
    }
    Err(anyhow!(
        "Scheduled task completion conflicted with concurrent changes"
    ))
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct CronJobInput {
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub schedule: Option<CronScheduleInput>,
    #[serde(default)]
    pub schedule_text: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub payload: Option<Value>,
    #[serde(default)]
    pub deliver: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_optional_boolish")]
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_boolish")]
    pub delete_after_run: Option<bool>,
    #[serde(default)]
    pub dedupe_key: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct CronScheduleInput {
    pub kind: String,
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub every_ms: Option<i64>,
    #[serde(default)]
    pub cron: Option<String>,
    #[serde(default)]
    pub tz: Option<String>,
}

#[derive(Clone)]
pub struct CronScheduler {
    config_store: ConfigStore,
    storage: Arc<dyn StorageBackend>,
    orchestrator: Arc<Orchestrator>,
    wake_signal: CronWakeSignal,
    runner_id: String,
    user_store: Arc<UserStore>,
    user_tool_manager: Arc<UserToolManager>,
    skills: Arc<RwLock<SkillRegistry>>,
    started: Arc<AtomicBool>,
}

impl CronScheduler {
    pub fn new(
        config_store: ConfigStore,
        storage: Arc<dyn StorageBackend>,
        orchestrator: Arc<Orchestrator>,
        wake_signal: CronWakeSignal,
        user_store: Arc<UserStore>,
        user_tool_manager: Arc<UserToolManager>,
        skills: Arc<RwLock<SkillRegistry>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config_store,
            storage,
            orchestrator,
            wake_signal,
            runner_id: format!("scheduler_{}", Uuid::new_v4().simple()),
            user_store,
            user_tool_manager,
            skills,
            started: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn wake_signal(&self) -> CronWakeSignal {
        self.wake_signal.clone()
    }

    pub fn wake(&self) {
        self.wake_signal.notify();
    }

    /// Starts the polling loop once per process. Every resident local form warms
    /// the same scheduler, so a second call must not create a second loop that
    /// would poll (and wake) the same storage twice.
    pub fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let scheduler = Arc::clone(self);
        long_task::spawn("cron.scheduler.loop", async move {
            scheduler.run_loop().await;
        });
    }

    /// One-shot tick for a caller that has no scheduler loop.
    ///
    /// 安卓版's `:background` process wakes from an alarm, starts a headless
    /// native desktop, drains whatever is due and exits. Claims go through the
    /// same `claim_due_cron_jobs` lease/CAS path as `run_loop`, so a live UI
    /// process and a waking tick can never execute the same job twice: whoever
    /// loses the claim sees a valid lease and skips it.
    pub async fn run_due_once(&self, max_runs: usize) -> Result<usize> {
        self.run_due_tick(max_runs, None, None).await
    }

    /// [`Self::run_due_once`] with a deadline and a shared progress counter.
    ///
    /// Jobs run one at a time. A single claim is made right before each run,
    /// never a batch, so `deadline` can stop the tick between jobs without
    /// leaving a freshly claimed job leased for a whole TTL. `progress` is
    /// stored after every finished job so a caller that abandons the future on
    /// timeout can still report how much work actually completed.
    pub async fn run_due_tick(
        &self,
        max_runs: usize,
        deadline: Option<Instant>,
        progress: Option<Arc<AtomicUsize>>,
    ) -> Result<usize> {
        if max_runs == 0 {
            return Ok(0);
        }
        let config = self.config_store.get().await;
        if !config.cron.enabled {
            info!("cron tick skipped: cron.enabled=false");
            return Ok(0);
        }
        // Capacity is shared with every other process: a job already running in
        // the UI process still occupies a slot.
        let running = self.count_running_jobs(now_ts()).await?;
        let capacity = (config.cron.max_concurrent_runs.max(1) as i64 - running).max(0);
        let capacity = capacity.min(max_runs as i64);
        let mut ran = 0usize;
        while (ran as i64) < capacity {
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                info!(ran, "cron tick deadline reached, stop claiming due jobs");
                break;
            }
            let claimed_at = now_ts();
            let lease_expires_at = cron_lease_expires_at(&config, claimed_at);
            let jobs = self.claim_due_jobs(claimed_at, 1, lease_expires_at).await?;
            let Some(job) = jobs.into_iter().next() else {
                break;
            };
            info!(
                job_id = %job.job_id,
                runner = %self.runner_id,
                "cron tick executing due job"
            );
            self.execute_job(job, "timer").await;
            ran += 1;
            if let Some(progress) = progress.as_ref() {
                progress.store(ran, Ordering::Relaxed);
            }
        }
        if ran > 0 {
            info!(ran, "cron tick finished due jobs");
        }
        Ok(ran)
    }

    async fn run_loop(self: Arc<Self>) {
        loop {
            let config = self.config_store.get().await;
            let cron_cfg = config.cron.clone();
            let wake_signal = self.wake_signal.clone();
            if !cron_cfg.enabled {
                tokio::select! {
                    _ = sleep(Duration::from_millis(cron_cfg.max_idle_sleep_ms.max(500))) => {
                        runtime_metrics::record_loop_tick("cron.scheduler.loop", "disabled_sleep");
                    }
                    _ = wake_signal.wait() => {
                        runtime_metrics::record_loop_tick("cron.scheduler.loop", "disabled_wake");
                    }
                }
                continue;
            }
            let now = now_ts();
            let running = match self.count_running_jobs(now).await {
                Ok(running) => running,
                Err(err) => {
                    error!(error = %err, "cron scheduler could not read running jobs");
                    sleep(Duration::from_millis(cron_cfg.poll_interval_ms.max(500))).await;
                    continue;
                }
            };
            let max_runs = cron_cfg.max_concurrent_runs.max(1) as i64;
            let capacity = (max_runs - running).max(0);
            if capacity > 0 {
                let jobs = self
                    .claim_due_jobs(now, capacity, cron_lease_expires_at(&config, now))
                    .await
                    .unwrap_or_else(|err| {
                        error!(error = %err, "cron scheduler could not claim due jobs");
                        Vec::new()
                    });
                for job in jobs {
                    let scheduler = Arc::clone(&self);
                    long_task::spawn("cron.scheduler.execute_job", async move {
                        scheduler.execute_job(job, "timer").await;
                    });
                }
            }
            let next = self.get_next_cron_run_at(now).await.unwrap_or_else(|err| {
                error!(error = %err, "cron scheduler could not read next run time");
                None
            });
            let sleep_ms = compute_scheduler_sleep_ms(
                now,
                next,
                cron_cfg.poll_interval_ms,
                cron_cfg.max_idle_sleep_ms,
            );
            tokio::select! {
                _ = sleep(Duration::from_millis(sleep_ms)) => {
                    runtime_metrics::record_loop_tick("cron.scheduler.loop", "sleep");
                }
                _ = wake_signal.wait() => {
                    runtime_metrics::record_loop_tick("cron.scheduler.loop", "wake");
                }
            }
        }
    }

    async fn count_running_jobs(&self, now: f64) -> Result<i64> {
        let storage = self.storage.clone();
        let count = run_cron_db("cron.scheduler.count_running", move || {
            storage.count_running_cron_jobs(now)
        })
        .await?;
        Ok(count)
    }

    async fn claim_due_jobs(
        &self,
        now: f64,
        limit: i64,
        lease_expires_at: f64,
    ) -> Result<Vec<CronJobRecord>> {
        let storage = self.storage.clone();
        let runner_id = self.runner_id.clone();
        let jobs = run_cron_db("cron.scheduler.claim_due_jobs", move || {
            storage.claim_due_cron_jobs(now, limit, &runner_id, lease_expires_at)
        })
        .await?;
        Ok(jobs)
    }

    async fn get_next_cron_run_at(&self, now: f64) -> Result<Option<f64>> {
        let storage = self.storage.clone();
        let next = run_cron_db("cron.scheduler.next_run_at", move || {
            storage.get_next_cron_run_at(now)
        })
        .await?;
        Ok(next)
    }

    async fn execute_job(&self, job: CronJobRecord, trigger: &str) {
        let runtime = CronRuntime::from_scheduler(self).await;
        runtime.execute_job(job, trigger).await;
    }
}

#[cfg(test)]
mod tests {
    use crate::storage::*;
    use serde_json::json;

    #[test]
    fn one_shot_delay_text_becomes_a_self_deleting_at_job() {
        let now = now_ts_test();
        let input: super::CronJobInput = serde_json::from_value(json!({
            "payload": {"message": "fixture one shot"},
            "schedule_text": "3 分钟后",
        }))
        .expect("input");
        let job = super::build_job_record("cron_user", "bound", None, now, input).expect("job");
        assert_eq!(job.schedule_kind, "at");
        assert!(job.delete_after_run, "one-shot jobs self-delete by default");
        let at = super::parse_rfc3339(job.schedule_at.as_deref().unwrap()).expect("at");
        let now_dt = chrono::DateTime::<chrono::Utc>::from_timestamp_millis((now * 1000.0) as i64)
            .expect("now");
        assert_eq!((at - now_dt).num_seconds(), 180);
    }

    #[test]
    fn absolute_schedule_text_becomes_an_at_job() {
        let now = now_ts_test();
        let input: super::CronJobInput = serde_json::from_value(json!({
            "payload": {"message": "fixture absolute"},
            "schedule_text": "2027-06-01 09:00",
        }))
        .expect("input");
        let job = super::build_job_record("cron_user", "bound", None, now, input).expect("job");
        assert_eq!(job.schedule_kind, "at");
        assert!(job.delete_after_run, "one-shot jobs self-delete by default");
        assert!(job.schedule_cron.is_none() && job.schedule_every_ms.is_none());
        let at = super::parse_rfc3339(job.schedule_at.as_deref().unwrap()).expect("at");
        // Naive input is read as local time, which is what the user typed.
        assert_eq!(
            at.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            "2027-06-01 09:00"
        );
    }

    #[test]
    fn main_delivery_is_marked_as_a_scheduled_message() {
        let prefix = crate::i18n::t("cron.delivery_prefix");
        let marked = super::CronRuntime::scheduled_delivery_message("hello", false);
        assert!(
            marked.starts_with(&prefix),
            "main delivery must carry the origin marker"
        );
        assert!(
            marked.ends_with("hello"),
            "payload text must survive the marker"
        );
        // The private trace of an isolated run is never read by the user.
        assert_eq!(
            super::CronRuntime::scheduled_delivery_message("hello", true),
            "hello"
        );
    }

    #[test]
    fn scheduled_turn_meta_marks_the_job_origin() {
        let meta = super::scheduled_turn_meta(Some(&json!({"__cron_job_id": "job_1"})));
        let meta = meta.expect("scheduled meta");
        assert_eq!(
            meta.get("type").and_then(super::Value::as_str),
            Some("scheduled")
        );
        assert_eq!(
            meta.get("job_id").and_then(super::Value::as_str),
            Some("job_1")
        );
        assert!(super::scheduled_turn_meta(Some(&json!({}))).is_none());
        assert!(super::scheduled_turn_meta(Some(&json!({"__cron_job_id": " "}))).is_none());
        assert!(super::scheduled_turn_meta(None).is_none());
    }

    /// A timer interrupts the running turn, but it must never delete a message
    /// the user already queued: interjection semantics, not thread cancel.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduled_preemption_keeps_queued_user_messages() {
        let (runtime, state, _dir) = runtime_fixture().await;
        let old = state
            .storage
            .accept_thread_turn("cron_user", "bound", &json!({"content":"running task"}))
            .unwrap();
        state
            .storage
            .update_thread_turn(
                "cron_user",
                "bound",
                old["turn_id"].as_str().unwrap(),
                "running",
                "",
                &json!({}),
            )
            .unwrap();
        state
            .storage
            .try_acquire_session_lock("bound", "cron_user", "agent_a", 60.0, 10)
            .unwrap();
        let queued_request = runtime
            .build_request(
                "cron_user",
                "bound",
                Some("agent_a"),
                "queued user text",
                None,
            )
            .await
            .unwrap();
        let thread_runtime = state
            .kernel
            .orchestrator
            .task_runtime
            .read()
            .upgrade()
            .expect("thread runtime");
        thread_runtime.clone().start();
        let outcome = thread_runtime
            .submit_user_request(queued_request)
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            crate::services::runtime::thread::ThreadSubmitOutcome::Queued(_)
        ));

        runtime
            .preempt_main_thread_for_scheduled_delivery("cron_user", "bound")
            .await
            .unwrap();

        let pending = state
            .user_store
            .list_agent_tasks_by_thread("thread_bound", Some("pending"), 10)
            .unwrap();
        assert_eq!(pending.len(), 1, "the queued user message must survive");
        assert_eq!(
            pending[0]
                .request_payload
                .get("question")
                .and_then(super::Value::as_str),
            Some("queued user text")
        );
    }

    /// A timer lands ahead of the thread's queued user messages: it is promoted
    /// like an interjection so the interruption actually delivers now.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduled_delivery_jumps_ahead_of_queued_user_messages() {
        let (runtime, state, _dir) = runtime_fixture().await;
        let old = state
            .storage
            .accept_thread_turn("cron_user", "bound", &json!({"content":"running task"}))
            .unwrap();
        state
            .storage
            .update_thread_turn(
                "cron_user",
                "bound",
                old["turn_id"].as_str().unwrap(),
                "running",
                "",
                &json!({}),
            )
            .unwrap();
        state
            .storage
            .try_acquire_session_lock("bound", "cron_user", "agent_a", 60.0, 10)
            .unwrap();
        let queued_request = runtime
            .build_request(
                "cron_user",
                "bound",
                Some("agent_a"),
                "queued user text",
                None,
            )
            .await
            .unwrap();
        let thread_runtime = state
            .kernel
            .orchestrator
            .task_runtime
            .read()
            .upgrade()
            .expect("thread runtime");
        thread_runtime.clone().start();
        let _ = thread_runtime
            .submit_user_request(queued_request)
            .await
            .unwrap();
        let delivery = tokio::spawn(async move {
            runtime
                .run_request_when_idle(
                    "cron_user",
                    "bound",
                    Some("agent_a"),
                    "scheduled fixture",
                    None,
                    "job_fixture",
                )
                .await
        });
        let tasks = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let tasks = state
                    .user_store
                    .list_agent_tasks_by_thread("thread_bound", Some("pending"), 10)
                    .unwrap();
                let promoted = tasks.iter().any(|task| {
                    task.request_payload
                        .get("question")
                        .and_then(super::Value::as_str)
                        == Some("scheduled fixture")
                        && task
                            .request_payload
                            .get("queue_priority")
                            .and_then(super::Value::as_i64)
                            == Some(1)
                });
                if promoted && tasks.len() >= 2 {
                    break tasks;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("both deliveries enqueue and the timer is promoted");
        let question = |task: &AgentTaskRecord| {
            task.request_payload
                .get("question")
                .and_then(super::Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let scheduled = tasks
            .iter()
            .find(|task| question(task) == "scheduled fixture")
            .expect("scheduled delivery enqueued");
        assert_eq!(
            scheduled
                .request_payload
                .get("queue_priority")
                .and_then(super::Value::as_i64),
            Some(1),
            "a timer delivery must dispatch ahead of queued chat messages"
        );
        let user = tasks
            .iter()
            .find(|task| question(task) == "queued user text")
            .expect("user message stays queued");
        assert_eq!(
            user.request_payload
                .get("queue_priority")
                .and_then(super::Value::as_i64)
                .unwrap_or(0),
            0
        );
        delivery.abort();
    }

    #[tokio::test]
    async fn isolated_run_thread_is_labeled_and_archived_after_delivery() {
        let (runtime, state, _directory) = runtime_fixture().await;
        let job = build_job("bound", "isolated", now_ts_test());
        let routing = runtime.resolve_session_routing(&job).expect("routing");
        runtime
            .build_request(
                "cron_user",
                &routing.run_session_id,
                None,
                "fixture scheduled run",
                routing.parent_session_id.as_deref(),
            )
            .await
            .expect("request");
        let record = state
            .storage
            .get_chat_session("cron_user", &routing.run_session_id)
            .unwrap()
            .expect("run session");
        assert_eq!(record.spawned_by.as_deref(), Some("cron"));
        assert!(record.spawn_label.is_some());
        assert_eq!(
            record.parent_session_id.as_deref(),
            Some(routing.deliver_session_id.as_str())
        );

        runtime.archive_run_thread("cron_user", &routing.run_session_id);
        let archived = state
            .storage
            .get_chat_session("cron_user", &routing.run_session_id)
            .unwrap()
            .expect("run session");
        assert_eq!(archived.status, "archived");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn disabling_job_preserves_active_lease_and_records_completion() {
        let (_runtime, state, _directory) = runtime_fixture().await;
        let now = now_ts_test();
        let mut job = build_job("bound", "main", now);
        super::assign_cron_job_lease(
            &mut job,
            "fixture_runner".into(),
            "fixture_token".into(),
            now,
            now + 60.0,
        );
        state.storage.upsert_cron_job(&job).unwrap();
        super::handle_cron_action(
            state.config_store.get().await,
            state.storage.clone(),
            None,
            None,
            state.user_store.clone(),
            state.user_tool_manager.clone(),
            state.skills.clone(),
            "cron_user",
            None,
            None,
            super::CronActionRequest {
                action: "disable".into(),
                job: Some(super::CronJobInput {
                    job_id: Some(job.job_id.clone()),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();
        let disabled = state
            .storage
            .get_cron_job("cron_user", &job.job_id)
            .unwrap()
            .unwrap();
        assert!(!disabled.enabled);
        assert_eq!(disabled.run_token, job.run_token);
        assert_eq!(state.storage.count_running_cron_jobs(now).unwrap(), 1);
        super::persist_cron_run_and_update_job(
            state.storage.as_ref(),
            job.clone(),
            "timer".into(),
            "ok".into(),
            None,
            None,
            now,
            1,
            now + 1.0,
        )
        .unwrap();
        let completed = state
            .storage
            .get_cron_job("cron_user", &job.job_id)
            .unwrap()
            .unwrap();
        assert!(!completed.enabled);
        assert!(completed.running_at.is_none());
        assert!(completed.next_run_at.is_none());
        assert_eq!(
            state
                .storage
                .list_cron_runs("cron_user", &job.job_id, 10)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn cron_next_run_does_not_skip_the_immediate_next_second() {
        let now = 1_700_000_000.25;
        assert_eq!(
            super::compute_next_cron(Some("* * * * * *"), None, now),
            Some(1_700_000_001.0)
        );
    }

    #[test]
    fn cron_rejects_unknown_timezone() {
        let input = super::CronScheduleInput {
            kind: "cron".into(),
            cron: Some("0 * * * *".into()),
            tz: Some("Invalid/Fixture".into()),
            at: None,
            every_ms: None,
        };
        assert!(super::normalize_schedule_input(&input).is_err());
    }

    #[test]
    fn cron_partial_config_keeps_scheduler_enabled() {
        let config: crate::config::CronConfig =
            serde_json::from_value(json!({"max_concurrent_runs": 2})).unwrap();
        assert!(config.enabled);
        let disabled: crate::config::CronConfig =
            serde_json::from_value(json!({"enabled": false})).unwrap();
        assert!(!disabled.enabled);
    }

    fn now_ts_test() -> f64 {
        chrono::Utc::now().timestamp_millis() as f64 / 1000.0
    }

    #[test]
    fn cron_routing_stays_bound_with_multiple_agent_threads() {
        let dir = tempfile::tempdir().unwrap();
        let db = SqliteStorage::new(dir.path().join("routing.db").to_string_lossy().into_owned());
        let now = now_ts_test();
        db.upsert_chat_session(&build_chat_session("bound", "agent_a", now))
            .unwrap();
        db.upsert_chat_session(&build_chat_session("newer", "agent_a", now + 100.0))
            .unwrap();
        let main =
            super::resolve_cron_session_routing(&db, &build_job("bound", "main", now)).unwrap();
        assert_eq!(main.run_session_id, "bound");
        let isolated =
            super::resolve_cron_session_routing(&db, &build_job("bound", "isolated", now)).unwrap();
        assert_eq!(isolated.deliver_session_id, "bound");
        assert_eq!(isolated.parent_session_id.as_deref(), Some("bound"));
        assert_ne!(isolated.run_session_id, "bound");
        let mut archived = build_chat_session("bound", "agent_a", now);
        archived.status = "archived".into();
        db.upsert_chat_session(&archived).unwrap();
        assert!(
            super::resolve_cron_session_routing(&db, &build_job("bound", "main", now)).is_err()
        );
    }

    async fn runtime_fixture() -> (
        super::CronRuntime,
        std::sync::Arc<crate::state::AppState>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = dir.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = dir.path().join("workspace").to_string_lossy().into_owned();
        config.agent_queue.enabled = true;
        config.tools.builtin.enabled = ["execute_command", "read_file"]
            .into_iter()
            .map(crate::tools::resolve_tool_name)
            .collect();
        let store = crate::config_store::ConfigStore::new(dir.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = std::sync::Arc::new(
            crate::state::AppState::new_with_options(
                store,
                config.clone(),
                crate::state::AppStateInitOptions::cli_default().with_start_thread_runtime(false),
            )
            .unwrap(),
        );
        let runtime = super::CronRuntime::from_parts(
            config,
            state.storage.clone(),
            state.kernel.orchestrator.clone(),
            super::CronWakeSignal::default(),
            state.user_store.clone(),
            state.user_tool_manager.clone(),
            state.skills.clone(),
        );
        state
            .storage
            .upsert_chat_session(&build_chat_session("bound", "agent_a", now_ts_test()))
            .unwrap();
        state
            .kernel
            .orchestrator
            .committer
            .freeze_session(
                "cron_user",
                "bound",
                "frozen fixture instructions",
                "fixture-workspace",
            )
            .await
            .unwrap();
        let mut agent = crate::user_store::build_default_agent_record_from_storage(
            state.storage.as_ref(),
            "cron_user",
        )
        .unwrap();
        agent.agent_id = "agent_a".into();
        state.user_store.upsert_user_agent(&agent).unwrap();
        (runtime, state, dir)
    }

    #[tokio::test]
    async fn cron_workspace_routes_main_and_isolated_requests_and_rejects_foreign_roots() {
        let (runtime, state, directory) = runtime_fixture().await;
        let now = now_ts_test();
        let root = directory.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        state
            .storage
            .upsert_workspace(&crate::storage::WorkspaceRecord {
                workspace_id: "fixture-project".into(),
                user_id: "cron_user".into(),
                name: "Fixture".into(),
                root_path: root.to_string_lossy().into_owned(),
                icon: "folder".into(),
                color: "blue".into(),
                sort_index: 0,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        let mut input: super::CronJobInput =
            serde_json::from_value(json!({"workspace_id": "fixture-project"})).unwrap();
        let session = super::prepare_cron_workspace(
            state.storage.clone(),
            "cron_user",
            &mut input,
            None,
            now,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(session.workspace_id.as_deref(), Some("fixture-project"));
        assert!(session.agent_id.is_none());
        assert_ne!(session.session_id, "bound");
        state.storage.upsert_chat_session(&session).unwrap();
        let main = runtime
            .build_request("cron_user", &session.session_id, None, "fixture", None)
            .await
            .unwrap();
        assert_eq!(main.workspace_id.as_deref(), Some("fixture-project"));
        let isolated = runtime
            .build_request(
                "cron_user",
                "fixture-isolated",
                None,
                "fixture",
                Some(&session.session_id),
            )
            .await
            .unwrap();
        assert_eq!(isolated.workspace_id.as_deref(), Some("fixture-project"));
        assert!(super::prepare_cron_workspace(
            state.storage.clone(),
            "cron_user",
            &mut input,
            Some(&session.session_id),
            now
        )
        .await
        .unwrap()
        .is_none());
        assert!(super::prepare_cron_workspace(
            state.storage.clone(),
            "other-fixture-user",
            &mut input,
            None,
            now
        )
        .await
        .is_err());
        let mut cloud: super::CronJobInput =
            serde_json::from_value(json!({"workspace_id": "__cloud__"})).unwrap();
        assert!(super::prepare_cron_workspace(
            state.storage.clone(),
            "cron_user",
            &mut cloud,
            None,
            now
        )
        .await
        .is_err());
        let cloud_session = super::prepare_cron_workspace(
            state.storage.clone(),
            "cloud-fixture-user",
            &mut cloud,
            None,
            now,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(cloud_session.workspace_id.is_none());
        let mut missing: super::CronJobInput =
            serde_json::from_value(json!({"workspace_id": "missing-workspace"})).unwrap();
        assert!(super::prepare_cron_workspace(
            state.storage.clone(),
            "cron_user",
            &mut missing,
            None,
            now
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn cron_workspace_retry_keeps_binding_and_switch_creates_a_new_thread() {
        let (runtime, state, directory) = runtime_fixture().await;
        let now = now_ts_test();
        for workspace_id in ["fixture-one", "fixture-two"] {
            let root = directory.path().join(workspace_id);
            std::fs::create_dir_all(&root).unwrap();
            state
                .storage
                .upsert_workspace(&crate::storage::WorkspaceRecord {
                    workspace_id: workspace_id.into(),
                    user_id: "cron_user".into(),
                    name: workspace_id.into(),
                    root_path: root.to_string_lossy().into_owned(),
                    icon: "folder".into(),
                    color: "blue".into(),
                    sort_index: 0,
                    created_at: now,
                    updated_at: now,
                })
                .unwrap();
        }
        let action = |action: &str, job: serde_json::Value| {
            super::handle_cron_action(
                runtime.config.clone(),
                runtime.storage.clone(),
                Some(runtime.orchestrator.clone()),
                Some(runtime.wake_signal.clone()),
                runtime.user_store.clone(),
                runtime.user_tool_manager.clone(),
                runtime.skills.clone(),
                "cron_user",
                Some("bound"),
                Some("agent_a"),
                super::CronActionRequest {
                    action: action.into(),
                    job: Some(serde_json::from_value(job).unwrap()),
                },
            )
        };
        let input = json!({
            "name": "fixture schedule", "workspace_id": "fixture-one",
            "dedupe_key": "fixture-retry", "session": "main",
            "schedule": {"kind": "every", "every_ms": 60000},
            "payload": {"message": "fixture message"}
        });
        let added = action("add", input.clone()).await.unwrap();
        let job_id = added["job"]["job_id"].as_str().unwrap();
        let first = state
            .storage
            .get_cron_job("cron_user", job_id)
            .unwrap()
            .unwrap();
        assert!(first.agent_id.is_none());
        assert_ne!(first.session_id, "bound");
        let retried = action("add", input).await.unwrap();
        assert_eq!(retried["job"]["job_id"], job_id);
        let retry = state
            .storage
            .get_cron_job("cron_user", job_id)
            .unwrap()
            .unwrap();
        assert_eq!(retry.session_id, first.session_id);
        action(
            "update",
            json!({"job_id": job_id, "workspace_id": "fixture-two"}),
        )
        .await
        .unwrap();
        let switched = state
            .storage
            .get_cron_job("cron_user", job_id)
            .unwrap()
            .unwrap();
        assert_ne!(switched.session_id, first.session_id);
        let original = state
            .storage
            .get_chat_session("cron_user", &first.session_id)
            .unwrap()
            .unwrap();
        let current = state
            .storage
            .get_chat_session("cron_user", &switched.session_id)
            .unwrap()
            .unwrap();
        assert_eq!(original.workspace_id.as_deref(), Some("fixture-one"));
        assert_eq!(current.workspace_id.as_deref(), Some("fixture-two"));
    }

    #[tokio::test]
    async fn cron_default_agent_inherits_approval_and_tools_without_cross_user_lookup() {
        let (runtime, state, _dir) = runtime_fixture().await;
        let mut agent = crate::user_store::build_default_agent_record_from_storage(
            state.storage.as_ref(),
            "cron_user",
        )
        .unwrap();
        agent.approval_mode = "full_auto".into();
        agent.tool_names = ["execute_command", "read_file"]
            .into_iter()
            .map(crate::tools::resolve_tool_name)
            .collect();
        agent.declared_tool_names = agent.tool_names.clone();
        agent.sandbox_container_id = 2;
        let snapshot =
            crate::services::default_agent_protocol::default_agent_config_from_record(&agent);
        state
            .user_store
            .set_meta(
                "default_agent:cron_user",
                &serde_json::to_string(&snapshot).unwrap(),
            )
            .unwrap();
        let mut other = snapshot;
        other.approval_mode = "suggest".into();
        state
            .user_store
            .set_meta(
                "default_agent:other_fixture_user",
                &serde_json::to_string(&other).unwrap(),
            )
            .unwrap();
        let mut bound = build_chat_session("default-bound", "__default__", now_ts_test());
        bound.tool_overrides.clear();
        state.storage.upsert_chat_session(&bound).unwrap();
        let user = super::build_virtual_user("cron_user");
        let interactive = crate::api::chat::build_chat_request(
            &state,
            &user,
            "default-bound",
            "fixture".into(),
            None,
            true,
            None,
            crate::api::chat::ChatRequestOverrides {
                tool_call_mode: None,
                approval_mode: None,
                reasoning_effort: None,
                inquiry_turn_id: None,
                dive: false,
            },
        )
        .await
        .unwrap();
        for alias in [None, Some("__default__"), Some("default")] {
            let request = runtime
                .build_request("cron_user", "fixture-child", alias, "fixture", None)
                .await
                .unwrap();
            assert_eq!(request.tool_names, interactive.tool_names);
            assert_eq!(
                request.config_overrides.as_ref().unwrap()["security"],
                interactive.config_overrides.as_ref().unwrap()["security"]
            );
            assert!(!crate::services::goal::has_direct_human_source(
                request.config_overrides.as_ref()
            ));
            assert_eq!(
                request.config_overrides.as_ref().unwrap()["security"]["approval_mode"],
                "full_auto"
            );
            assert_eq!(request.workspace_container_id, Some(2));
            let mut effective = runtime.config.clone();
            effective.security.approval_mode = request.config_overrides.as_ref().unwrap()
                ["security"]["approval_mode"]
                .as_str()
                .map(str::to_string);
            for tool in ["execute_command", "read_file"] {
                let tool = crate::tools::resolve_tool_name(tool);
                assert!(
                    request
                        .tool_names
                        .iter()
                        .any(|name| crate::tools::resolve_tool_name(name) == tool),
                    "missing {tool}"
                );
                let decision = crate::exec_policy::evaluate_tool_call(
                    &effective,
                    &tool,
                    &json!({"content":"echo fixture"}),
                    Some("fixture-child"),
                    Some("cron_user"),
                );
                assert!(
                    decision.is_none_or(|decision| decision.allowed && !decision.requires_approval)
                );
            }
        }
    }

    #[tokio::test]
    async fn cron_custom_agent_preserves_restrictions_and_rejects_missing_agent() {
        let (runtime, state, _dir) = runtime_fixture().await;
        let mut agent = state
            .user_store
            .get_user_agent_by_id("agent_a")
            .unwrap()
            .unwrap();
        agent.approval_mode = "suggest".into();
        // Agent update entry points persist canonical names, including the
        // declared selection used when intersecting thread restrictions.
        agent.tool_names = ["execute_command", "read_file"]
            .into_iter()
            .map(crate::tools::resolve_tool_name)
            .collect();
        agent.declared_tool_names = agent.tool_names.clone();
        state.user_store.upsert_user_agent(&agent).unwrap();
        let mut parent = build_chat_session("bound", "agent_a", now_ts_test());
        parent.tool_overrides = vec!["read_file".into()];
        state.storage.upsert_chat_session(&parent).unwrap();
        let request = runtime
            .build_request(
                "cron_user",
                "restricted-child",
                Some("agent_a"),
                "fixture",
                Some("bound"),
            )
            .await
            .unwrap();
        assert_eq!(
            request
                .tool_names
                .iter()
                .map(|name| crate::tools::resolve_tool_name(name))
                .collect::<Vec<_>>(),
            vec![crate::tools::resolve_tool_name("read_file")]
        );
        assert_eq!(
            request.config_overrides.unwrap()["security"]["approval_mode"],
            "suggest"
        );
        parent.tool_overrides = vec!["__no_tools__".into()];
        state.storage.upsert_chat_session(&parent).unwrap();
        let request = runtime
            .build_request(
                "cron_user",
                "no-tools-child",
                Some("agent_a"),
                "fixture",
                Some("bound"),
            )
            .await
            .unwrap();
        assert_eq!(request.tool_names, vec!["__no_tools__"]);
        // Explicit user restrictions still bound the inherited agent tool set.
        state
            .user_store
            .set_user_tool_access(
                "cron_user",
                Some(&vec![crate::tools::resolve_tool_name("read_file")]),
            )
            .unwrap();
        let request = runtime
            .build_request(
                "cron_user",
                "user-restricted-child",
                Some("agent_a"),
                "fixture",
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            request
                .tool_names
                .iter()
                .map(|name| crate::tools::resolve_tool_name(name))
                .collect::<Vec<_>>(),
            vec![crate::tools::resolve_tool_name("read_file")]
        );
        // A selected agent owned by someone else must not fall back to all tools.
        agent.user_id = "other_fixture_user".into();
        state.user_store.upsert_user_agent(&agent).unwrap();
        assert!(runtime
            .build_request(
                "cron_user",
                "denied-child",
                Some("agent_a"),
                "fixture",
                None
            )
            .await
            .is_err());
        assert!(runtime
            .build_request(
                "cron_user",
                "missing-child",
                Some("missing-agent"),
                "fixture",
                None
            )
            .await
            .is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cron_real_loop_claims_due_job_and_persists_terminal_failure() {
        let (_runtime, state, _dir) = runtime_fixture().await;
        let now = now_ts_test();
        let mut job = build_job("missing-thread", "isolated", now);
        job.schedule_kind = "at".into();
        job.schedule_at = super::format_ts(Some(now + 0.15));
        job.schedule_every_ms = None;
        job.next_run_at = Some(now + 0.15);
        state.storage.upsert_cron_job(&job).unwrap();
        let scheduler = state.control.cron.clone();
        let task = tokio::spawn(scheduler.run_loop());
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let stored = state
                    .storage
                    .get_cron_job("cron_user", &job.job_id)
                    .unwrap()
                    .unwrap();
                if stored.last_run_at.is_some() {
                    break stored;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await;
        task.abort();
        let stored =
            result.expect("actual scheduler must execute a due task without a service or model");
        assert_eq!(stored.last_status.as_deref(), Some("error"));
        assert!(stored.last_error.as_deref().unwrap().contains("routing"));
        assert!(stored.running_at.is_none());
        let runs = state
            .storage
            .list_cron_runs("cron_user", &job.job_id, 10)
            .unwrap();
        assert_eq!(runs.len(), 1);
    }

    /// 安卓版's `:background` tick runs against a desktop that has no due job:
    /// it must report zero, claim nothing, and leave no lease behind.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cron_tick_without_due_jobs_reports_zero() {
        let (_runtime, state, _dir) = runtime_fixture().await;
        let ran = state
            .control
            .cron
            .run_due_once(4)
            .await
            .expect("a tick without due jobs must succeed");
        assert_eq!(ran, 0);
        assert_eq!(
            state
                .storage
                .count_running_cron_jobs(now_ts_test())
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn cron_disabled_cannot_acknowledge_a_new_schedule() {
        let (mut runtime, _state, _dir) = runtime_fixture().await;
        runtime.config.cron.enabled = false;
        let result = super::handle_cron_action(
            runtime.config,
            runtime.storage,
            Some(runtime.orchestrator),
            Some(runtime.wake_signal),
            runtime.user_store,
            runtime.user_tool_manager,
            runtime.skills,
            "cron_user",
            Some("bound"),
            Some("agent_a"),
            super::CronActionRequest {
                action: "add".into(),
                job: None,
            },
        )
        .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("cron.enabled=false"));
    }

    #[tokio::test]
    async fn cron_disabled_accepts_explicitly_disabled_schedule() {
        let (mut runtime, _state, _dir) = runtime_fixture().await;
        runtime.config.cron.enabled = false;
        let result = super::handle_cron_action(
            runtime.config.clone(),
            runtime.storage.clone(),
            Some(runtime.orchestrator.clone()),
            Some(runtime.wake_signal.clone()),
            runtime.user_store.clone(),
            runtime.user_tool_manager.clone(),
            runtime.skills.clone(),
            "cron_user",
            Some("bound"),
            Some("agent_a"),
            super::CronActionRequest {
                action: "add".into(),
                job: Some(super::CronJobInput {
                    job_id: None,
                    name: None,
                    schedule: None,
                    schedule_text: Some("every 5 minutes".into()),
                    session: None,
                    payload: Some(json!({"message": "deferred"})),
                    deliver: None,
                    enabled: Some(false),
                    delete_after_run: None,
                    dedupe_key: None,
                    session_id: None,
                    agent_id: None,
                    workspace_id: None,
                }),
            },
        )
        .await
        .expect("disabled schedules should be storable");
        assert_eq!(result["job"]["enabled"], false);
        assert!(result["job"]["next_run_at"].is_null());
    }

    #[test]
    fn cron_input_accepts_string_booleans() {
        let request: super::CronActionRequest = serde_json::from_value(json!({
            "action": "add",
            "job": {
                "enabled": "False",
                "delete_after_run": "TRUE"
            }
        }))
        .expect("string booleans should be accepted");
        let job = request.job.expect("job");
        assert_eq!(job.enabled, Some(false));
        assert_eq!(job.delete_after_run, Some(true));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cron_main_delivery_preempts_active_bound_thread_before_acceptance() {
        let (runtime, state, _dir) = runtime_fixture().await;
        let old = state
            .storage
            .accept_thread_turn("cron_user", "bound", &json!({"content":"active work"}))
            .unwrap();
        state.monitor.register_continuation(
            "bound",
            "cron_user",
            "agent_a",
            "active work",
            false,
            1,
        );
        state
            .storage
            .try_acquire_session_lock("bound", "cron_user", "agent_a", 60.0, 10)
            .unwrap();

        runtime
            .preempt_main_thread_for_scheduled_delivery("cron_user", "bound")
            .await
            .unwrap();

        let monitor = state.monitor.get_record("bound").unwrap();
        assert_eq!(monitor["status"], "cancelling");
        assert_eq!(monitor["cancel_source"], "scheduled_delivery");
        // The old durable turn remains its own identity until its active runner
        // writes the cancellation terminal; no future scheduled output may use it.
        let turns = state
            .storage
            .list_thread_turns("cron_user", "bound", None, 10)
            .unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0]["turn_id"], old["turn_id"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cron_busy_thread_queues_once_and_cancel_settles_only_scheduled_turn() {
        let (runtime, state, _dir) = runtime_fixture().await;
        // Scheduled delivery is protected even if an operator disables normal
        // interactive queueing. The job itself is still a durable inbox event.
        state
            .config_store
            .update(|config| config.agent_queue.enabled = false)
            .await
            .unwrap();
        let old = state
            .storage
            .accept_thread_turn("cron_user", "bound", &json!({"content":"existing task"}))
            .unwrap();
        state
            .storage
            .update_thread_turn(
                "cron_user",
                "bound",
                old["turn_id"].as_str().unwrap(),
                "running",
                "",
                &json!({}),
            )
            .unwrap();
        state
            .storage
            .try_acquire_session_lock("bound", "cron_user", "agent_a", 60.0, 10)
            .unwrap();
        let task = tokio::spawn(async move {
            runtime
                .run_request_when_idle(
                    "cron_user",
                    "bound",
                    Some("agent_a"),
                    "scheduled fixture",
                    None,
                    "job_fixture",
                )
                .await
        });
        let queued = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(task) = state
                    .user_store
                    .list_agent_tasks_by_thread("thread_bound", None, 10)
                    .unwrap()
                    .pop()
                {
                    break task;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(queued.status, "pending");
        // The delivery keeps the scheduler identity in its durable payload so
        // the admitted turn can be attributed to the job.
        assert_eq!(
            queued
                .request_payload
                .pointer("/config_overrides/__cron_job_id")
                .and_then(|v| v.as_str()),
            Some("job_fixture"),
            "scheduled delivery must record its job id"
        );
        let accepted_turns = state
            .storage
            .list_thread_turns("cron_user", "bound", None, 10)
            .unwrap();
        assert_eq!(accepted_turns.len(), 2);
        let scheduled_turn = accepted_turns
            .iter()
            .find(|turn| turn["turn_id"] != old["turn_id"])
            .expect("scheduled delivery owns a distinct turn");
        assert_eq!(scheduled_turn["trigger_kind"], "user");
        assert_eq!(scheduled_turn["root_turn_id"], scheduled_turn["turn_id"]);
        assert_eq!(scheduled_turn["status"], "queued");
        state
            .kernel
            .thread_runtime
            .cancel_task(&queued.task_id)
            .await
            .unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        let turns = state
            .storage
            .list_thread_turns("cron_user", "bound", None, 10)
            .unwrap();
        assert_eq!(turns[0]["status"], "cancelled");
        assert_eq!(turns[1]["status"], "running");
        assert_eq!(turns[1]["turn_id"], old["turn_id"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn isolated_run_stays_out_of_lists_and_never_writes_into_the_bound_thread() {
        let (runtime, state, _dir) = runtime_fixture().await;
        let job = build_job("bound", "isolated", now_ts_test());
        let routing = runtime.resolve_session_routing(&job).unwrap();
        runtime
            .build_request(
                "cron_user",
                &routing.run_session_id,
                None,
                "fixture scheduled run",
                routing.parent_session_id.as_deref(),
            )
            .await
            .unwrap();
        let run_session = state
            .storage
            .get_chat_session("cron_user", &routing.run_session_id)
            .unwrap()
            .expect("run session exists");
        assert_eq!(run_session.spawned_by.as_deref(), Some("cron"));
        assert_eq!(
            run_session.parent_session_id.as_deref(),
            Some(routing.deliver_session_id.as_str())
        );
        // A scheduled run is an execution trace, not a thread the user opened:
        // no list surface shows it, neither as active nor as archived.
        for status in [Some("active"), Some("archived"), None] {
            let (rows, _) = state
                .storage
                .list_chat_sessions_by_status("cron_user", None, None, status, 0, 50)
                .unwrap();
            assert!(
                rows.iter()
                    .all(|record| record.session_id != routing.run_session_id),
                "run thread must stay hidden for status {status:?}"
            );
        }
        // Nothing is injected into the bound thread; the run thread owns the result.
        let turns = state
            .storage
            .list_thread_turns("cron_user", "bound", None, 10)
            .unwrap();
        assert!(
            turns.is_empty(),
            "bound thread must not receive a synthetic turn"
        );
        runtime.archive_run_thread("cron_user", &routing.run_session_id);
        let archived = state
            .storage
            .get_chat_session("cron_user", &routing.run_session_id)
            .unwrap()
            .expect("run session still readable by id");
        assert_eq!(archived.status, "archived");
    }

    mod task_binding;

    fn build_chat_session(session_id: &str, agent_id: &str, now: f64) -> ChatSessionRecord {
        ChatSessionRecord {
            session_id: session_id.to_string(),
            user_id: "cron_user".to_string(),
            title: session_id.to_string(),
            status: "active".to_string(),
            created_at: now,
            updated_at: now,
            last_message_at: now,
            agent_id: Some(agent_id.to_string()),
            workspace_id: None,
            tool_overrides: Vec::new(),
            parent_session_id: None,
            parent_message_id: None,
            spawn_label: None,
            spawned_by: None,
        }
    }

    fn build_job(session_id: &str, session_target: &str, now: f64) -> CronJobRecord {
        CronJobRecord {
            job_id: format!("job_{session_target}"),
            user_id: "cron_user".to_string(),
            session_id: session_id.to_string(),
            agent_id: Some("agent_a".to_string()),
            name: Some("job".to_string()),
            session_target: session_target.to_string(),
            payload: json!({ "message": "ping" }),
            deliver: None,
            enabled: true,
            delete_after_run: false,
            schedule_kind: "every".to_string(),
            schedule_at: None,
            schedule_every_ms: Some(1000),
            schedule_cron: None,
            schedule_tz: None,
            dedupe_key: None,
            next_run_at: Some(now + 1.0),
            running_at: None,
            runner_id: None,
            run_token: None,
            heartbeat_at: None,
            lease_expires_at: None,
            last_run_at: None,
            last_status: None,
            last_error: None,
            consecutive_failures: 0,
            auto_disabled_reason: None,
            created_at: now,
            updated_at: now,
        }
    }
}
