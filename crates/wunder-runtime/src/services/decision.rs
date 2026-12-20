//! 决策模型（Laya `/v1/systemone` 通用接口）调用。
//!
//! 决策模型不是对话模型：它在一个 state 上回答若干结构化问题（choice / score /
//! noul），返回选项或概率，用于本地判定类任务。这里只实现 wunder 需要的
//! `choice` 请求和响应解析，保持与 Laya `laya-serve` 的通用提供商协议一致。

use serde_json::{json, Map, Value};
use std::time::Duration;

use crate::config::Config;
use crate::services::llm::is_decision_model;

pub const SYSTEMONE_PATH: &str = "/v1/systemone";
pub const DEFAULT_DECISION_TIMEOUT_SECS: u64 = 4;

#[derive(Clone, Debug)]
pub struct DecisionModel {
    pub key: String,
    pub model: Option<String>,
    pub endpoint: String,
    pub api_key: Option<String>,
    pub timeout: Duration,
}

/// 把模型配置的 base_url 归一成 `/v1/systemone` 完整地址。
/// 支持填 `http://host:port`、`http://host:port/v1` 或已完整地址。
pub fn systemone_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.ends_with(SYSTEMONE_PATH) {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/systemone")
    } else {
        format!("{trimmed}{SYSTEMONE_PATH}")
    }
}

/// 按模型键解析决策模型配置：仅接受已启用、带 base_url 的决策类型模型。
pub fn decision_model(config: &Config, key: &str) -> Option<DecisionModel> {
    let key = key.trim();
    let entry = config.llm.models.get(key)?;
    if !is_decision_model(entry) || entry.enable == Some(false) {
        return None;
    }
    let base_url = entry.base_url.as_deref().unwrap_or("").trim();
    if base_url.is_empty() {
        return None;
    }
    Some(DecisionModel {
        key: key.to_string(),
        model: non_empty(entry.model.as_deref()),
        endpoint: systemone_endpoint(base_url),
        api_key: non_empty(entry.api_key.as_deref()),
        timeout: Duration::from_secs(
            entry
                .timeout_s
                .unwrap_or(DEFAULT_DECISION_TIMEOUT_SECS)
                .clamp(1, 60),
        ),
    })
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

impl DecisionModel {
    /// 发送一次 `/v1/systemone` 请求，返回响应 JSON。
    pub async fn ask(&self, state: &str, questions: Value) -> Result<Value, String> {
        let mut body = json!({
            "state": state,
            "questions": questions,
        });
        if let Some(model) = &self.model {
            body["model"] = json!(model);
        }
        let client = crate::http_client::new();
        let mut request = client.post(&self.endpoint).json(&body);
        if let Some(api_key) = &self.api_key {
            request = request.bearer_auth(api_key);
        }
        let endpoint = self.endpoint.clone();
        let work = async move {
            let response = request
                .send()
                .await
                .map_err(|error| format!("决策模型请求失败：{error}"))?;
            let status = response.status();
            if !status.is_success() {
                let text = response.text().await.unwrap_or_default();
                let snippet: String = text.chars().take(200).collect();
                return Err(format!("决策模型返回 {status}：{snippet}"));
            }
            response
                .json::<Value>()
                .await
                .map_err(|error| format!("决策模型响应无法解析：{error}"))
        };
        tokio::time::timeout(self.timeout, work)
            .await
            .map_err(|_| format!("决策模型请求超时（{}）", endpoint))?
    }

    /// 对 state 提一个 `choice` 问题，返回选中的选项键（小写）。
    pub async fn choice(
        &self,
        state: &str,
        question_id: &str,
        instructions: &str,
        criteria: &[(&str, &str)],
    ) -> Result<String, String> {
        let mut options = Map::new();
        for (label, description) in criteria {
            options.insert((*label).to_string(), json!(description));
        }
        let questions = json!({
            question_id: {
                "type": "choice",
                "instructions": instructions,
                "criteria": Value::Object(options),
            }
        });
        let response = self.ask(state, questions).await?;
        choice_from_response(&response, question_id)
    }
}

/// 从 Laya `/v1/systemone` 响应中取出指定 choice 问题的选中项。
pub fn choice_from_response(response: &Value, question_id: &str) -> Result<String, String> {
    let answer = response
        .get("answers")
        .and_then(|answers| answers.get(question_id))
        .ok_or_else(|| "决策模型响应缺少答案".to_string())?;
    answer
        .get("choice")
        .and_then(Value::as_str)
        .map(|choice| choice.trim().to_ascii_lowercase())
        .filter(|choice| !choice.is_empty())
        .ok_or_else(|| "决策模型未返回 choice".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_normalizes_base_url_shapes() {
        assert_eq!(
            systemone_endpoint("http://127.0.0.1:8000"),
            "http://127.0.0.1:8000/v1/systemone"
        );
        assert_eq!(
            systemone_endpoint(" http://127.0.0.1:8000/ "),
            "http://127.0.0.1:8000/v1/systemone"
        );
        assert_eq!(
            systemone_endpoint("http://127.0.0.1:8000/v1"),
            "http://127.0.0.1:8000/v1/systemone"
        );
        assert_eq!(
            systemone_endpoint("http://127.0.0.1:8000/v1/systemone"),
            "http://127.0.0.1:8000/v1/systemone"
        );
    }

    #[test]
    fn choice_is_read_from_jev_answers() {
        let response = json!({
            "model": "laya-rl-agent",
            "answers": {
                "voice_address": {
                    "type": "choice",
                    "choice": "Command",
                    "probabilities": {"command": 0.9, "ignore": 0.05, "uncertain": 0.05}
                }
            }
        });
        assert_eq!(
            choice_from_response(&response, "voice_address"),
            Ok("command".to_string())
        );
        assert!(choice_from_response(&json!({"answers": {}}), "voice_address").is_err());
        let noul = json!({"answers": {"voice_address": {"type": "noul", "noul": 0.8}}});
        assert!(choice_from_response(&noul, "voice_address").is_err());
    }

    #[test]
    fn only_enabled_decision_models_with_base_url_resolve() {
        let mut config = Config::default();
        config.llm.models.insert(
            "laya".into(),
            crate::config::LlmModelConfig {
                model_type: Some("decision".into()),
                base_url: Some("http://127.0.0.1:8000".into()),
                model: Some("".into()),
                ..Default::default()
            },
        );
        let resolved = decision_model(&config, "laya").expect("decision model");
        assert_eq!(resolved.endpoint, "http://127.0.0.1:8000/v1/systemone");
        assert!(resolved.model.is_none());
        assert!(decision_model(&config, "missing").is_none());
    }
}
