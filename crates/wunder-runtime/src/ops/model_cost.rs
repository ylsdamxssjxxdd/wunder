//! DeepSeek public CNY tariff on measured provider usage. Never debit quota or
//! infer a thread's bill from an account balance shared by concurrent clients.
use crate::{core::config::LlmModelConfig, schemas::TokenUsage};
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// 10^-8 CNY is an exact integer for every single-token rate on the tariff.
// https://api-docs.deepseek.com/zh-cn/quick_start/pricing/ (2026-12-16)
#[derive(Clone, Copy)]
pub(crate) struct Tariff {
    rates: [u64; 3],
    peak: bool,
}

// State Council calendars: 国办发明电〔2025〕7号, 〔2026〕10号.
// Weekend makeup workdays remain off-peak under the provider's Mon–Fri rule.
fn is_peak(at: DateTime<Utc>) -> bool {
    let t = at.with_timezone(&chrono_tz::Asia::Shanghai);
    let holiday = matches!(
        (t.year(), t.month(), t.day()),
        (_, 1, 1..=3)
            | (_, 5, 1..=5)
            | (_, 10, 1..=7)
            | (2026, 2, 15..=23)
            | (2026, 4, 4..=6)
            | (2026, 6, 19..=21)
            | (2026, 9, 25..=27)
            | (2027, 2, 5..=13)
            | (2027, 4, 3..=5)
            | (2027, 6, 9)
            | (2027, 9, 15)
    );
    !holiday && t.weekday().number_from_monday() <= 5 && matches!(t.hour(),9..=11 | 14..=17)
}

impl Tariff {
    pub(crate) fn for_request(config: &LlmModelConfig, at: DateTime<Utc>) -> Option<Self> {
        let rates = match config.model.as_deref()?.trim() {
            "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-flash-vision-exp" => {
                [2, 100, 400]
            }
            "deepseek-v4-pro" => [15, 450, 1350],
            _ => return None,
        };
        let base = crate::llm::resolve_model_base_url(config)?;
        let url = reqwest::Url::parse(&base).ok()?;
        if url.scheme() != "https"
            || url.host_str() != Some("api.deepseek.com")
            || url.port().is_some()
        {
            return None;
        }
        Some(Self {
            rates,
            peak: is_peak(at),
        })
    }

    pub(crate) fn charge(self, usage: &TokenUsage) -> Option<Charge> {
        // Missing/malformed, simulated and locally estimated usage is not a free call.
        if usage.estimated || usage.total == 0 {
            return None;
        }
        let miss = usage.input.checked_add(usage.cache_write)?;
        let out = usage
            .output
            .checked_add(usage.reasoning.unwrap_or_default())?;
        if usage.cache_read.checked_add(miss)?.checked_add(out)? != usage.total {
            return None;
        }
        let mult = if self.peak { 2 } else { 1 };
        let [h, m, o] = self.rates;
        let hit_e8 = usage.cache_read.checked_mul(h * mult)?;
        let miss_e8 = miss.checked_mul(m * mult)?;
        let output_e8 = out.checked_mul(o * mult)?;
        let total_e8 = hit_e8.checked_add(miss_e8)?.checked_add(output_e8)?;
        Some(Charge {
            hit_e8,
            miss_e8,
            output_e8,
            total_e8,
            peak: self.peak,
        })
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Charge {
    hit_e8: u64,
    miss_e8: u64,
    output_e8: u64,
    total_e8: u64,
    peak: bool,
}

#[derive(Clone, Copy, Debug, Default, Hash, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ModelCost {
    requests: u64,
    peak_requests: u64,
    hit_e8: u64,
    miss_e8: u64,
    output_e8: u64,
    summary_e8: u64,
}

impl ModelCost {
    pub(crate) fn add(&mut self, charge: Charge, purpose: &str) {
        self.requests = self.requests.saturating_add(1);
        self.peak_requests = self.peak_requests.saturating_add(u64::from(charge.peak));
        self.hit_e8 = self.hit_e8.saturating_add(charge.hit_e8);
        self.miss_e8 = self.miss_e8.saturating_add(charge.miss_e8);
        self.output_e8 = self.output_e8.saturating_add(charge.output_e8);
        if purpose == "compaction" {
            self.summary_e8 = self.summary_e8.saturating_add(charge.total_e8);
        }
    }
    pub(crate) fn record_event(&mut self, event: &Value) {
        if let Some(raw) = event.get("usage_charge") {
            if let Ok(charge) = serde_json::from_value::<Charge>(raw.clone()) {
                self.add(charge, event["purpose"].as_str().unwrap_or_default());
            }
        }
    }
    pub(crate) fn view(&self) -> Value {
        if self.requests == 0 {
            return Value::Null;
        }
        let yuan = |value: u64| value as f64 / 100_000_000.;
        let total = yuan(
            self.hit_e8
                .saturating_add(self.miss_e8)
                .saturating_add(self.output_e8),
        );
        json!({"source":"deepseek_usage_estimate", "priced_requests":self.requests,
            "peak_requests":self.peak_requests,"total_cny":total,
            "per_100_cny":total*100./self.requests as f64,
            "hit_cny":yuan(self.hit_e8),"miss_cny":yuan(self.miss_e8),"output_cny":yuan(self.output_e8),
            "compaction_cny":yuan(self.summary_e8)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    fn route() -> LlmModelConfig {
        LlmModelConfig {
            provider: Some("deepseek".into()),
            model: Some("deepseek-flash".into()),
            ..Default::default()
        }
    }
    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 16, hour - 8, 0, 0).unwrap()
    }
    #[test]
    fn model_cost_uses_beijing_price_at_dispatch() {
        for h in [8, 9, 11, 12, 13, 14, 17, 18] {
            assert_eq!(is_peak(at(h)), matches!(h, 9 | 11 | 14 | 17));
        }
        for (y, m, d) in [(2026, 12, 19), (2026, 10, 1), (2027, 2, 8)] {
            assert!(!is_peak(Utc.with_ymd_and_hms(y, m, d, 2, 0, 0).unwrap()));
        }
        let mut cfg = route();
        let mut u = TokenUsage {
            input: 20,
            cache_read: 80,
            output: 4,
            reasoning: Some(6),
            total: 110,
            ..Default::default()
        };
        let tariff = Tariff::for_request(&cfg, at(10)).unwrap();
        assert_eq!(tariff.charge(&u).unwrap().total_e8, 12320);
        assert_eq!(
            Tariff::for_request(&cfg, at(13))
                .unwrap()
                .charge(&u)
                .unwrap()
                .total_e8,
            6160
        );
        u.estimated = true;
        assert!(tariff.charge(&u).is_none());
        cfg.provider = Some("openai_compatible".into());
        cfg.base_url = Some("https://example.invalid/v1".into());
        assert!(Tariff::for_request(&cfg, at(10)).is_none());
        assert!(ModelCost::default().view().is_null());
    }
    #[test]
    fn model_cost_counts_compaction_once_across_eviction() {
        let mut sum = ModelCost::default();
        let t = Tariff::for_request(&route(), at(10)).unwrap();
        let u = TokenUsage {
            input: 250067,
            cache_read: 768,
            output: 1274,
            total: 252109,
            ..Default::default()
        };
        sum.record_event(&json!({"usage_charge":t.charge(&u),"purpose":"compaction"}));
        let mut hydrated: ModelCost = serde_json::from_value(json!(sum)).unwrap();
        let response = TokenUsage {
            input: 100,
            output: 100,
            total: 200,
            ..Default::default()
        };
        hydrated.add(t.charge(&response).unwrap(), "response");
        assert_eq!(hydrated.view()["compaction_cny"], json!(0.51035672));
        assert_eq!(hydrated.view()["priced_requests"], 2);
        assert!((hydrated.view()["per_100_cny"].as_f64().unwrap() - 25.567836).abs() < 1e-8);
    }
}
