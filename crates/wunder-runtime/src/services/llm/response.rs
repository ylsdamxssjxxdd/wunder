use super::payload::normalize_tool_arguments_json;
use super::{extract_stream_text, ChatMessage};
use crate::core::json_schema::normalize_tool_input_schema;
use crate::core::tool_args::sanitize_tool_call_payload;
use crate::tools::is_freeform_tool_name;
use serde_json::{json, Value};

pub(super) fn build_anthropic_messages(messages: &[ChatMessage]) -> (Option<String>, Vec<Value>) {
    let mut system_parts = Vec::new();
    let mut output = Vec::new();

    for message in messages {
        let role = message.role.trim().to_ascii_lowercase();
        match role.as_str() {
            "system" => {
                let text = flatten_message_text(&message.content);
                if !text.trim().is_empty() {
                    system_parts.push(text);
                }
            }
            "assistant" => {
                let mut blocks = Vec::new();
                if let Some(thinking) = message
                    .anthropic_thinking_blocks
                    .as_ref()
                    .and_then(Value::as_array)
                {
                    blocks.extend(thinking.iter().cloned());
                }
                let text = flatten_message_text(&message.content);
                if !text.trim().is_empty() {
                    blocks.push(json!({
                        "type": "text",
                        "text": text,
                    }));
                }
                if let Some(tool_payload) = message.tool_calls.as_ref() {
                    for (index, call) in extract_openai_tool_calls(tool_payload).iter().enumerate()
                    {
                        if let Some(tool_use) =
                            openai_tool_call_to_anthropic_tool_use_block(call, index)
                        {
                            blocks.push(tool_use);
                        }
                    }
                }
                append_anthropic_message(&mut output, "assistant", blocks);
            }
            "tool" => {
                let tool_use_id = message
                    .tool_call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty());
                let content = anthropic_content_blocks(&message.content);
                let blocks = if let Some(tool_use_id) = tool_use_id {
                    let has_media = content
                        .iter()
                        .any(|block| block.get("type").and_then(Value::as_str) != Some("text"));
                    let content = if has_media {
                        Value::Array(content)
                    } else {
                        Value::String(flatten_message_text(&message.content))
                    };
                    vec![json!({
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": content,
                    })]
                } else {
                    content
                };
                append_anthropic_message(&mut output, "user", blocks);
            }
            _ => {
                let mut blocks = anthropic_content_blocks(&message.content);
                let has_media = blocks
                    .iter()
                    .any(|block| block.get("type").and_then(Value::as_str) != Some("text"));
                if !has_media {
                    let text = flatten_message_text(&message.content);
                    blocks = if text.trim().is_empty() {
                        Vec::new()
                    } else {
                        vec![json!({ "type": "text", "text": text })]
                    };
                }
                if blocks.is_empty() {
                    continue;
                }
                append_anthropic_message(&mut output, "user", blocks);
            }
        }
    }

    if output.is_empty() {
        output.push(json!({
            "role": "user",
            "content": [{
                "type": "text",
                "text": "",
            }],
        }));
    }

    let system = if system_parts.is_empty() {
        None
    } else {
        Some(system_parts.join("\n\n"))
    };
    (system, output)
}

fn append_anthropic_message(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut() {
        let same_role = last
            .get("role")
            .and_then(Value::as_str)
            .map(|value| value == role)
            .unwrap_or(false);
        if same_role {
            if let Some(existing) = last.get_mut("content").and_then(Value::as_array_mut) {
                existing.extend(blocks);
                return;
            }
        }
    }
    messages.push(json!({
        "role": role,
        "content": blocks,
    }));
}

fn anthropic_content_blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) if !text.trim().is_empty() => {
            vec![json!({ "type": "text", "text": text })]
        }
        Value::Array(parts) => parts.iter().filter_map(anthropic_content_block).collect(),
        Value::Object(_) => anthropic_content_block(content).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn anthropic_content_block(part: &Value) -> Option<Value> {
    if let Some(text) = part.as_str() {
        return (!text.trim().is_empty()).then(|| json!({ "type": "text", "text": text }));
    }
    if part.get("type").and_then(Value::as_str) == Some("image") && part.get("source").is_some() {
        return Some(part.clone());
    }
    if let Some(text) = part.get("text").and_then(Value::as_str) {
        return (!text.trim().is_empty()).then(|| json!({ "type": "text", "text": text }));
    }
    if part.get("type").and_then(Value::as_str) != Some("image_url") {
        return None;
    }
    let url = match part.get("image_url")? {
        Value::String(url) => url.as_str(),
        Value::Object(map) => map.get("url")?.as_str()?,
        _ => return None,
    };
    let (metadata, data) = url.split_once(',')?;
    let media_type = metadata
        .strip_prefix("data:")
        .and_then(|value| value.split(';').next())
        .filter(|value| value.to_ascii_lowercase().starts_with("image/"))?;
    if !metadata
        .split(';')
        .any(|token| token.eq_ignore_ascii_case("base64"))
    {
        return None;
    }
    Some(json!({
        "type": "image",
        "source": { "type": "base64", "media_type": media_type, "data": data }
    }))
}

fn flatten_message_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.to_string(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                if let Some(text) = item.as_str() {
                    return Some(text.to_string());
                }
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    return Some(text.to_string());
                }
                if let Some(text) = item.get("content").and_then(Value::as_str) {
                    return Some(text.to_string());
                }
                None
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => {
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                return text.to_string();
            }
            if let Some(content) = map.get("content") {
                return flatten_message_text(content);
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn extract_openai_tool_calls(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items.clone(),
        Value::Object(map) => {
            if let Some(items) = map.get("tool_calls").and_then(Value::as_array) {
                return items.clone();
            }
            if map.get("function").is_some() {
                return vec![value.clone()];
            }
            if map.get("name").and_then(Value::as_str).is_some()
                && (map.get("arguments").is_some() || map.get("input").is_some())
            {
                return vec![value.clone()];
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn openai_tool_call_to_anthropic_tool_use_block(
    call: &Value,
    fallback_index: usize,
) -> Option<Value> {
    let Value::Object(map) = call else {
        return None;
    };
    let name = map
        .get("function")
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .or_else(|| map.get("name").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let tool_use_id = map
        .get("id")
        .or_else(|| map.get("call_id"))
        .or_else(|| map.get("tool_call_id"))
        .or_else(|| map.get("toolCallId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("toolu_{}", fallback_index + 1));

    let args_value = map
        .get("function")
        .and_then(|value| value.get("arguments"))
        .and_then(Value::as_str)
        .and_then(|value| serde_json::from_str::<Value>(value).ok())
        .or_else(|| map.get("input").cloned())
        .unwrap_or_else(|| json!({}));
    let input = if args_value.is_object() {
        args_value
    } else {
        json!({ "input": args_value })
    };

    Some(json!({
        "type": "tool_use",
        "id": tool_use_id,
        "name": name,
        "input": input,
    }))
}

pub(super) fn openai_tool_definition_to_anthropic_tool(tool: &Value) -> Option<Value> {
    let Value::Object(map) = tool else {
        return None;
    };
    if let Some(function) = map.get("function").and_then(Value::as_object) {
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        let description = function
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string);
        let mut input_schema = normalize_tool_input_schema(function.get("parameters"));
        if !input_schema.is_object() {
            input_schema = json!({ "type": "object", "properties": {} });
        }
        let mut payload = json!({
            "name": name,
            "input_schema": input_schema,
        });
        if let Some(description) = description {
            payload["description"] = Value::String(description);
        }
        return Some(payload);
    }

    if map.get("name").and_then(Value::as_str).is_some() && map.get("input_schema").is_some() {
        return Some(tool.clone());
    }
    None
}

fn anthropic_tool_use_block_to_openai(block: &Value, fallback_index: usize) -> Option<Value> {
    let Value::Object(map) = block else {
        return None;
    };
    let name = map
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_string();
    let id = map
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("call_{}", fallback_index + 1));
    let arguments = map
        .get("input")
        .and_then(|value| serde_json::to_string(value).ok())
        .unwrap_or_else(|| "{}".to_string());
    Some(json!({
        "type": "function",
        "id": id,
        "function": {
            "name": name,
            "arguments": normalize_tool_arguments_json(&arguments),
        }
    }))
}

pub(super) fn anthropic_thinking_blocks(body: &Value) -> Option<Value> {
    let body = body.get("message").unwrap_or(body);
    let blocks = body
        .get("content")?
        .as_array()?
        .iter()
        .filter(|block| {
            matches!(
                block.get("type").and_then(Value::as_str),
                Some("thinking" | "redacted_thinking")
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    (!blocks.is_empty()).then_some(Value::Array(blocks))
}

pub(super) fn parse_anthropic_body(body: &Value) -> (String, String, Option<Value>) {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tool_calls = Vec::new();

    if let Some(blocks) = body.get("content").and_then(Value::as_array) {
        for (index, block) in blocks.iter().enumerate() {
            let block_type = block
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match block_type.as_str() {
                "text" => {
                    let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                    if !text.is_empty() {
                        content.push_str(text);
                    }
                }
                "thinking" => {
                    let text = block
                        .get("thinking")
                        .or_else(|| block.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !text.is_empty() {
                        if !reasoning.is_empty() {
                            reasoning.push('\n');
                        }
                        reasoning.push_str(text);
                    }
                }
                "tool_use" => {
                    if let Some(tool_call) = anthropic_tool_use_block_to_openai(block, index) {
                        tool_calls.push(tool_call);
                    }
                }
                _ => {}
            }
        }
    }

    if content.trim().is_empty() {
        if let Some(text) = body.get("completion").and_then(Value::as_str) {
            content = text.to_string();
        }
    }

    let tool_calls = if tool_calls.is_empty() {
        None
    } else {
        Some(Value::Array(tool_calls))
    };
    (content, reasoning, tool_calls)
}

pub(super) fn parse_chat_completion_body(body: &Value) -> (String, String, Option<Value>) {
    let message = body
        .get("choices")
        .and_then(|value| value.get(0))
        .and_then(|value| value.get("message"))
        .cloned()
        .unwrap_or(Value::Null);
    let content = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let reasoning = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tool_calls = extract_tool_calls(&message);
    (content, reasoning, tool_calls)
}

pub(super) fn parse_responses_body(body: &Value) -> (String, String, Option<Value>) {
    let response = body.get("response").unwrap_or(body);
    let (content, reasoning, tool_calls) = extract_responses_output(response);
    let tool_calls = if tool_calls.is_empty() {
        None
    } else {
        Some(Value::Array(tool_calls))
    };
    (content, reasoning, tool_calls)
}

pub(super) fn extract_responses_output(response: &Value) -> (String, String, Vec<Value>) {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();

    let output_items = response
        .get("output")
        .and_then(Value::as_array)
        .or_else(|| response.as_array());
    if let Some(items) = output_items {
        for (idx, item) in items.iter().enumerate() {
            let item_type = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match item_type.as_str() {
                "message" => {
                    let text = extract_response_message_text(item);
                    if !text.is_empty() {
                        content.push_str(&text);
                    }
                }
                "reasoning" => {
                    let text = extract_response_reasoning(item);
                    if !text.is_empty() {
                        if !reasoning.is_empty() {
                            reasoning.push('\n');
                        }
                        reasoning.push_str(&text);
                    }
                }
                "function_call" => {
                    if let Some(tool_call) = response_tool_call_to_openai(item, idx) {
                        tool_calls.push(tool_call);
                    }
                }
                "custom_tool_call" => {
                    if let Some(tool_call) = response_tool_call_to_openai(item, idx) {
                        tool_calls.push(tool_call);
                    }
                }
                _ => {}
            }
        }
    }

    if content.trim().is_empty() {
        if let Some(text) = response.get("output_text").and_then(Value::as_str) {
            content = text.to_string();
        } else if let Some(text) = response.get("text").and_then(Value::as_str) {
            content = text.to_string();
        }
    }

    (content, reasoning, tool_calls)
}

fn extract_response_message_text(item: &Value) -> String {
    if let Some(content) = item.get("content") {
        let text = extract_stream_text(Some(content));
        if !text.is_empty() {
            return text;
        }
    }
    item.get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn extract_response_reasoning(item: &Value) -> String {
    if let Some(summary) = item.get("summary") {
        let text = extract_stream_text(Some(summary));
        if !text.is_empty() {
            return text;
        }
    }
    item.get("text")
        .or_else(|| item.get("summary_text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn response_tool_call_to_openai(item: &Value, fallback_index: usize) -> Option<Value> {
    let Value::Object(map) = item else {
        return None;
    };
    let name = map
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| {
            map.get("function")
                .and_then(|value| value.get("name"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let is_custom_item = map
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|value| value.eq_ignore_ascii_case("custom_tool_call"));
    let arguments = map
        .get("arguments")
        .and_then(Value::as_str)
        .or_else(|| {
            map.get("function")
                .and_then(|value| value.get("arguments"))
                .and_then(Value::as_str)
        })
        .map(normalize_tool_arguments_json)
        .or_else(|| {
            map.get("input")
                .and_then(Value::as_str)
                .and_then(|input| serde_json::to_string(&json!({ "input": input })).ok())
        })
        .unwrap_or_default();
    let call_id = map
        .get("call_id")
        .or_else(|| map.get("id"))
        .or_else(|| map.get("tool_call_id"))
        .or_else(|| map.get("toolCallId"))
        .and_then(Value::as_str)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("call_{}", fallback_index + 1));
    let mut call = json!({
        "type": "function",
        "id": call_id,
        "function": {
            "name": name,
            "arguments": arguments,
        }
    });
    if is_custom_item {
        call["input_kind"] = Value::String("text".to_string());
    }
    Some(call)
}

pub(super) fn extract_tool_calls(message: &Value) -> Option<Value> {
    let Value::Object(map) = message else {
        return None;
    };
    let mut payload = map
        .get("tool_calls")
        .or_else(|| map.get("tool_call"))
        .or_else(|| map.get("function_call"))
        .or_else(|| map.get("functionCall"))
        .map(sanitize_tool_call_payload)?;
    mark_freeform_tool_calls(&mut payload);
    match &payload {
        Value::Array(items) if items.is_empty() => None,
        _ => Some(payload),
    }
}

/// ChatCompletions 的响应没有 custom 类型，只能按工具名补回内部标记；
/// 回放时会再按当前请求的工具声明校正，不会仅凭名字决定协议类型。
fn mark_freeform_tool_calls(payload: &mut Value) {
    match payload {
        Value::Array(items) => {
            for item in items {
                mark_freeform_tool_call(item);
            }
        }
        other => mark_freeform_tool_call(other),
    }
}

fn mark_freeform_tool_call(item: &mut Value) {
    let Some(map) = item.as_object_mut() else {
        return;
    };
    let name = map
        .get("function")
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .or_else(|| map.get("name").and_then(Value::as_str))
        .unwrap_or("")
        .trim();
    if is_freeform_tool_name(name) {
        map.insert("input_kind".to_string(), Value::String("text".to_string()));
    }
}

pub(super) fn has_stream_tool_activity(payload: Option<&Value>) -> bool {
    payload.is_some_and(|value| extract_tool_calls(value).is_some())
}

pub(super) fn is_false_tool_stop_reason(value: Option<&Value>) -> bool {
    let Some(raw) = value.and_then(Value::as_str).map(str::trim) else {
        return false;
    };
    matches!(
        raw.to_ascii_lowercase().as_str(),
        "tool_calls" | "tool_call" | "function_call" | "tooluse" | "tool_use"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, content: Value) -> ChatMessage {
        ChatMessage {
            role: role.to_string(),
            content,
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: (role == "tool").then(|| "call-1".to_string()),
        }
    }

    #[test]
    fn anthropic_messages_keep_inline_and_file_images() {
        let messages = vec![
            message(
                "user",
                json!([
                    { "type": "text", "text": "inspect" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
                ]),
            ),
            message(
                "tool",
                json!([
                    { "type": "text", "text": "stored" },
                    { "type": "image", "source": { "type": "file", "file_id": "file-1" } }
                ]),
            ),
        ];

        let (_, output) = build_anthropic_messages(&messages);

        assert_eq!(
            output[0].pointer("/content/1/source/type"),
            Some(&json!("base64"))
        );
        assert_eq!(
            output[0].pointer("/content/2/content/1/source/file_id"),
            Some(&json!("file-1"))
        );
    }
}
