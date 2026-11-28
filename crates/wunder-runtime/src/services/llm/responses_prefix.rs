use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const MAX_TRACKED_ITEMS: usize = 4096;

#[derive(Debug)]
pub(crate) struct ResponsesPrefix {
    envelope: [u8; 32],
    input_count: usize,
    items: Vec<[u8; 32]>,
}

impl ResponsesPrefix {
    pub(super) fn capture(payload: &Value) -> Self {
        let input = payload["input"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        Self {
            envelope: fingerprint(
                [
                    "model",
                    "instructions",
                    "tools",
                    "tool_choice",
                    "parallel_tool_calls",
                    "prompt_cache_key",
                    "reasoning",
                    "text",
                ]
                .into_iter()
                .map(|key| &payload[key]),
            ),
            input_count: input.len(),
            items: input
                .iter()
                .take(MAX_TRACKED_ITEMS)
                .map(|item| fingerprint(std::iter::once(item)))
                .collect(),
        }
    }

    pub(crate) fn compare(&self, previous: Option<&Self>) -> Value {
        let mut result = json!({"input_items": self.input_count});
        if let Some(previous) = previous {
            let shared = previous
                .items
                .iter()
                .zip(&self.items)
                .take_while(|(left, right)| left == right)
                .count();
            let envelope_matches = self.envelope == previous.envelope;
            let comparison = if !envelope_matches {
                "tool_or_request_settings_changed"
            } else if shared == previous.input_count && self.input_count >= shared {
                "prefix_preserved"
            } else if shared == MAX_TRACKED_ITEMS {
                "comparison_limit"
            } else {
                "input_prefix_changed"
            };
            result["previous_input_items"] = json!(previous.input_count);
            result["shared_input_items"] = json!(shared);
            result["comparison"] = json!(comparison);
        }
        result
    }
}

fn fingerprint<'a>(values: impl IntoIterator<Item = &'a Value>) -> [u8; 32] {
    struct HashWriter(Sha256);

    impl std::io::Write for HashWriter {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.0.update(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut writer = HashWriter(Sha256::new());
    for value in values {
        serde_json::to_writer(&mut writer, value).expect("JSON value writes to digest");
        writer.0.update(b"\n");
    }
    writer.0.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_appended_history_from_changed_input_and_tools() {
        let mut payload = json!({"model":"test", "tools":[{"name":"lookup"}], "input":[
            {"role":"system", "content":"fixed"}, {"role":"user", "content":"test"}
        ]});
        let first = ResponsesPrefix::capture(&payload);
        payload["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"reasoning", "encrypted_content":"opaque"}));
        let extended = ResponsesPrefix::capture(&payload);
        assert_eq!(
            extended.compare(Some(&first)),
            json!({
                "input_items":3, "previous_input_items":2, "shared_input_items":2, "comparison":"prefix_preserved"
            })
        );
        payload["input"][1]["content"] = json!("changed");
        let rewritten = ResponsesPrefix::capture(&payload);
        assert_eq!(
            rewritten.compare(Some(&extended))["comparison"],
            "input_prefix_changed"
        );
        assert_eq!(rewritten.compare(Some(&extended))["shared_input_items"], 1);

        payload["tools"][0]["name"] = json!("other");
        let changed_tools = ResponsesPrefix::capture(&payload);
        assert_eq!(
            changed_tools.compare(Some(&rewritten))["comparison"],
            "tool_or_request_settings_changed"
        );
        assert_eq!(
            changed_tools.compare(Some(&rewritten))["shared_input_items"],
            3
        );
    }
}
