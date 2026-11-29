use super::*;
use crate::core::blocking;
use crate::llm::LlmClient;

impl Orchestrator {
    pub(super) fn with_quota_tracking_admission(
        &self,
        client: LlmClient,
        user_id: &str,
        is_admin: bool,
        emitter: &EventEmitter,
        round_info: RoundInfo,
        model: Option<&str>,
    ) -> LlmClient {
        let storage = self.storage.clone();
        let user_id = user_id.to_string();
        let emitter = emitter.clone();
        let monitor = self.monitor.clone();
        // The dispatched model is part of the usage record: a child card and the
        // account ledger must name the model that actually served the request,
        // not whichever model the agent happened to be configured with.
        let model = model
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        client.with_request_admission(move || {
            let storage = storage.clone();
            let user_id = user_id.clone();
            let emitter = emitter.clone();
            let monitor = monitor.clone();
            let model = model.clone();
            async move {
                let account = if is_admin {
                    None
                } else {
                    let status = blocking::run_db("orchestrator.quota.consume", move || {
                        storage.consume_user_quota(
                            &user_id,
                            &UserStore::today_string(),
                            UserStore::default_daily_quota(),
                            1,
                        )
                    })
                    .await
                    .map_err(|err| OrchestratorError::internal(err.to_string()))?;
                    let Some(status) = status else {
                        return Ok(());
                    };
                    if !status.allowed {
                        return Err(OrchestratorError::user_quota_insufficient(status).into());
                    }
                    Some(status)
                };

                // A dispatched provider request is always observable, even when it is exempt
                // from account billing. Keeping request count and account debit separate makes
                // administrator sessions, retries, and compaction requests unambiguous.
                let session_model_requests = monitor.record_model_request(emitter.session_id(), 1);
                let turn_model_requests = emitter.record_model_request(1);
                let account_credits_consumed = if account.is_some() {
                    emitter.record_account_credit_consumption(1)
                } else {
                    emitter.accumulated_account_credit_consumption()
                };
                let mut payload = json!({
                    "request_count": 1,
                    "turn_request_count": turn_model_requests,
                    "session_request_count": session_model_requests,
                    "billable": !is_admin,
                    "account_credits_consumed": account_credits_consumed,
                });
                if let Some(status) = account {
                    let fields = payload.as_object_mut().expect("model request usage object");
                    fields.insert(
                        "account".to_string(),
                        json!({
                            "balance": status.balance,
                            "granted_total": status.granted_total,
                            "used_total": status.used_total,
                            "daily_grant": status.daily_grant,
                            "last_grant_date": status.last_grant_date,
                        }),
                    );
                }
                if let Some(model) = model.as_deref() {
                    payload
                        .as_object_mut()
                        .expect("model request usage object")
                        .insert("model".to_string(), json!(model));
                }
                round_info
                    .insert_into(payload.as_object_mut().expect("model request usage object"));
                emitter.emit("model_request_usage", payload).await;
                Ok(())
            }
        })
    }
}
