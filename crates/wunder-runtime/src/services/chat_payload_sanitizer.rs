use serde_json::{Map, Value};
use std::borrow::Cow;

const INLINE_IMAGE_OMITTED_MARKER: &str = "wunder://omitted-inline-image";
/// 唯一的内联图省略占位。持久化省略、请求预算淘汰、跨轮不还原三条路径都用
/// 这一份文案：同一张图在不同轮次里必须是同一段文本，否则前缀会来回抖动，
/// 提示词缓存整段失效（见 `docs/形式化证明/context-cache-prefix/`）。
pub const INLINE_IMAGE_OMITTED_TEXT: &str = "[inline image omitted from persisted context]";
/// 占位后面紧跟的路径提示。与读图 followup 的 `[image_path:]` 分开命名，避免
/// 被当成“这张图就在此处”的路径标记而触发重新内联。
const IMAGE_OMITTED_PATH_PREFIX: &str = "[image_omitted_path:";
// 读图 followup 用纯文本记录原图路径，既能让模型知道该重读哪个文件，
// 又不会把非标准字段带进模型的 image_url 请求结构。
const IMAGE_PATH_MARKER_PREFIX: &str = "[image_path:";
const DATA_IMAGE_JSON_PREFIX: &str = "data:image";
const BASE64_HEADER_MARKER: &str = ";base64";
const BASE64_URL_MARKER: &str = ";base64,";

pub fn sanitize_persisted_chat_payload(payload: &Value) -> Value {
    let mut sanitized = payload.clone();
    sanitize_inline_images_in_value(&mut sanitized);
    sanitized
}

pub fn sanitize_persisted_model_context_message(message: Value) -> Value {
    let mut sanitized = message;
    sanitize_inline_images_in_value(&mut sanitized);
    sanitized
}

pub fn sanitize_loaded_chat_record(mut record: Value) -> Value {
    sanitize_inline_images_in_value(&mut record);
    record
}

pub fn sanitize_inline_image_data_urls_in_json_text(text: &str) -> Cow<'_, str> {
    if text.trim().is_empty() || !contains_ascii_case_insensitive(text, DATA_IMAGE_JSON_PREFIX) {
        return Cow::Borrowed(text);
    }

    let mut output = String::with_capacity(text.len().min(8192));
    let mut cursor = 0;
    let mut changed = false;
    while cursor < text.len() {
        let Some(relative_start) =
            find_ascii_case_insensitive(&text[cursor..], DATA_IMAGE_JSON_PREFIX)
        else {
            break;
        };
        let start = cursor + relative_start;
        let Some(end) = inline_image_data_url_json_end(text, start) else {
            cursor = start + DATA_IMAGE_JSON_PREFIX.len();
            continue;
        };
        let candidate = &text[start..end];
        if !is_json_inline_image_data_url(candidate) {
            cursor = start + DATA_IMAGE_JSON_PREFIX.len();
            continue;
        }

        output.push_str(&text[cursor..start]);
        let mime = inline_image_mime_from_json_data_url(candidate)
            .unwrap_or_else(|| "image/*".to_string());
        output.push_str(&format!(
            "{INLINE_IMAGE_OMITTED_MARKER}; mime={mime}; original_chars={}",
            candidate.len()
        ));
        cursor = end;
        changed = true;
    }

    if !changed {
        return Cow::Borrowed(text);
    }
    output.push_str(&text[cursor..]);
    Cow::Owned(output)
}

pub fn parse_sanitized_persisted_chat_payload(text: &str) -> (Option<Value>, Option<String>) {
    if text.trim().is_empty() {
        return (None, None);
    }
    let sanitized_text = sanitize_inline_image_data_urls_in_json_text(text);
    let text_changed = matches!(sanitized_text, Cow::Owned(_));
    let value = serde_json::from_str::<Value>(sanitized_text.as_ref())
        .ok()
        .map(sanitize_loaded_chat_record);
    let repaired_text = if text_changed {
        value
            .as_ref()
            .and_then(|value| serde_json::to_string(value).ok())
    } else {
        None
    };
    (value, repaired_text)
}

/// 文本是否为「图片已省略」占位（持久化省略图像像素后的标记）。
///
/// 占位有两种形态：裸文案，以及裸文案后跟 `[image_omitted_path:...]` 的
/// 带路径版本。凡是占位都必须能在这里被认出来，否则恢复流程会把它当成
/// 普通文本跳过，图片再也回不到上下文。
pub fn is_omitted_image_placeholder_text(text: &str) -> bool {
    let text = text.trim();
    if text == INLINE_IMAGE_OMITTED_TEXT {
        return true;
    }
    text.strip_prefix(INLINE_IMAGE_OMITTED_TEXT)
        .map(str::trim_start)
        .is_some_and(|rest| rest.starts_with(IMAGE_OMITTED_PATH_PREFIX))
}

/// 占位 + 路径提示的完整形态：`[inline image omitted ...] [image_omitted_path:/a.png]`。
/// 预算淘汰后的图靠它保留“该重读哪个文件”的信息，同时不改变占位本体的文本。
pub fn omitted_image_placeholder_with_path(path: Option<&str>) -> String {
    let path = path.map(str::trim).filter(|path| !path.is_empty());
    match path {
        Some(path) => {
            let mut text = String::with_capacity(INLINE_IMAGE_OMITTED_TEXT.len() + path.len() + 32);
            text.push_str(INLINE_IMAGE_OMITTED_TEXT);
            text.push(' ');
            text.push_str(IMAGE_OMITTED_PATH_PREFIX);
            text.push_str(path);
            text.push(']');
            text
        }
        None => INLINE_IMAGE_OMITTED_TEXT.to_string(),
    }
}

/// 从占位文本里解析被省略图像的原始路径。
pub fn omitted_image_path_in_text(text: &str) -> Option<String> {
    let start = text.find(IMAGE_OMITTED_PATH_PREFIX)? + IMAGE_OMITTED_PATH_PREFIX.len();
    let end = text[start..].find(']')? + start;
    let path = text[start..end].trim();
    (!path.is_empty()).then(|| path.to_string())
}

/// 只解析 `[image_path:...]` 源路径提示，不把省略占位的
/// `[image_omitted_path:...]` 当成后续图片的源路径。
pub fn image_source_path_in_text(text: &str) -> Option<String> {
    parse_marker_path(text, IMAGE_PATH_MARKER_PREFIX)
}

fn parse_marker_path(text: &str, prefix: &str) -> Option<String> {
    let start = text.find(prefix)? + prefix.len();
    let end = text[start..].find(']')? + start;
    let path = text[start..end].trim();
    (!path.is_empty()).then(|| path.to_string())
}

/// 从一段文本里解析 `[image_path:...]` 提示中的原始路径。占位与路径提示
/// 都是纯文本 part，恢复时按出现顺序把每个占位配给它前面最近的路径提示。
pub fn image_path_marker_in_text(text: &str) -> Option<String> {
    // 预算淘汰的占位把路径写在 `[image_omitted_path:]` 里；它同样表达“这张图
    // 来自这个文件”，但恢复时只按占位本体识别，不会因为看到它就重新内联。
    if let Some(path) = image_source_path_in_text(text) {
        return Some(path);
    }
    parse_marker_path(text, IMAGE_OMITTED_PATH_PREFIX)
}

fn sanitize_inline_images_in_value(value: &mut Value) -> bool {
    match value {
        Value::String(text) => sanitize_inline_image_text(text),
        Value::Array(items) => sanitize_inline_images_in_array(items),
        Value::Object(map) => sanitize_inline_images_in_map(map),
        _ => false,
    }
}

fn sanitize_inline_images_in_array(items: &mut Vec<Value>) -> bool {
    let mut changed = false;
    // content 数组里，图片前面通常有一条 `[image_path:...]` 提示。持久化成
    // 占位时必须带上同一个路径，否则同一条消息在“请求内预算淘汰”和“持久化
    // 省略”两条路径上得到不同文本，下一轮前缀会从这条消息断开。
    let mut last_path: Option<String> = None;
    for item in items.iter_mut() {
        if let Some(text) = item.get("text").and_then(Value::as_str) {
            if let Some(path) = image_source_path_in_text(text) {
                last_path = Some(path);
            }
        }
        let was_image_part = item
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|value| value.eq_ignore_ascii_case("image_url"));
        let item_changed = sanitize_inline_images_in_value(item);
        changed |= item_changed;
        if item_changed && was_image_part {
            if let Some(path) = last_path.as_deref() {
                item["text"] = Value::String(omitted_image_placeholder_with_path(Some(path)));
            }
        }
    }
    changed
}

fn sanitize_inline_images_in_map(map: &mut Map<String, Value>) -> bool {
    let mut changed = false;
    let is_content_image_part = map
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|value| value.eq_ignore_ascii_case("image_url"));
    if let Some(image_url) = map.get_mut("image_url") {
        let image_changed = sanitize_image_url_value(image_url);
        if image_changed && is_content_image_part {
            map.clear();
            map.insert("type".to_string(), Value::String("text".to_string()));
            map.insert(
                "text".to_string(),
                Value::String(INLINE_IMAGE_OMITTED_TEXT.to_string()),
            );
            return true;
        }
        changed |= image_changed;
    }
    if let Some(url) = map.get_mut("url") {
        changed |= sanitize_inline_images_in_value(url);
    }
    for (key, value) in map.iter_mut() {
        if key == "image_url" || key == "url" {
            continue;
        }
        changed |= sanitize_inline_images_in_value(value);
    }
    if changed {
        map.entry("inline_image_omitted".to_string())
            .or_insert(Value::Bool(true));
    }
    changed
}

fn sanitize_image_url_value(value: &mut Value) -> bool {
    match value {
        Value::String(text) => sanitize_inline_image_text(text),
        Value::Object(map) => {
            let mut changed = false;
            if let Some(url) = map.get_mut("url") {
                changed |= sanitize_inline_images_in_value(url);
            }
            for (key, inner) in map.iter_mut() {
                if key == "url" {
                    continue;
                }
                changed |= sanitize_inline_images_in_value(inner);
            }
            if changed {
                map.entry("omitted".to_string())
                    .or_insert(Value::Bool(true));
            }
            changed
        }
        _ => sanitize_inline_images_in_value(value),
    }
}

fn sanitize_inline_image_text(text: &mut String) -> bool {
    let trimmed = text.trim();
    if is_omitted_inline_image_marker(trimmed) {
        return true;
    }
    if !is_inline_image_data_url(trimmed) {
        return false;
    }
    let original_len = text.len();
    let mime = inline_image_mime(trimmed).unwrap_or("image/*");
    *text = format!("{INLINE_IMAGE_OMITTED_MARKER}; mime={mime}; original_chars={original_len}");
    true
}

fn is_inline_image_data_url(value: &str) -> bool {
    let trimmed = value.trim_start();
    trimmed.len() > "data:image/".len()
        && starts_with_ascii_case_insensitive(trimmed, "data:image/")
        && contains_ascii_case_insensitive(trimmed, BASE64_URL_MARKER)
}

fn inline_image_mime(value: &str) -> Option<&str> {
    let trimmed = value.trim_start();
    let comma = trimmed.find(',')?;
    let header = &trimmed[..comma];
    let separator = header.find(';').unwrap_or(header.len());
    Some(&header[5..separator])
}

fn is_omitted_inline_image_marker(value: &str) -> bool {
    value.trim_start().starts_with(INLINE_IMAGE_OMITTED_MARKER)
}

fn inline_image_data_url_json_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'}' | b']' => return Some(index),
            b'\\' => index = (index + 2).min(bytes.len()),
            byte if byte.is_ascii_whitespace() => return Some(index),
            _ => index += 1,
        }
    }
    Some(bytes.len())
}

fn is_json_inline_image_data_url(value: &str) -> bool {
    if !starts_with_json_data_image_prefix(value) {
        return false;
    }
    let Some(comma) = value.find(',') else {
        return false;
    };
    let header = &value[..comma];
    contains_ascii_case_insensitive(header, BASE64_HEADER_MARKER) && value.len() > comma + 1
}

fn starts_with_json_data_image_prefix(value: &str) -> bool {
    let prefix_len = DATA_IMAGE_JSON_PREFIX.len();
    if value.len() <= prefix_len
        || !value[..prefix_len].eq_ignore_ascii_case(DATA_IMAGE_JSON_PREFIX)
    {
        return false;
    }
    match value.as_bytes().get(prefix_len) {
        Some(b'/') => true,
        Some(b'\\') => value.as_bytes().get(prefix_len + 1) == Some(&b'/'),
        _ => false,
    }
}

fn inline_image_mime_from_json_data_url(value: &str) -> Option<String> {
    let comma = value.find(',')?;
    let header = value[..comma].replace("\\/", "/");
    let separator = header.find(';').unwrap_or(header.len());
    let mime = header.get(5..separator)?.trim();
    if mime.is_empty() {
        None
    } else {
        Some(mime.to_string())
    }
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    find_ascii_case_insensitive(haystack, needle).is_some()
}

fn starts_with_ascii_case_insensitive(value: &str, prefix: &str) -> bool {
    value
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn persisted_chat_payload_sanitizes_inline_image_parts() {
        let payload = json!({
            "role": "user",
            "content": [
                {"type": "text", "text": "inspect"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
            ],
            "meta": {"type": "model_context_internal"}
        });

        let sanitized = sanitize_persisted_chat_payload(&payload);
        let serialized = sanitized.to_string();

        assert!(!serialized.contains("data:image/png;base64"));
        assert!(serialized.contains("inline image omitted"));
    }

    #[test]
    fn image_path_marker_parses_hint_with_trailing_prose() {
        assert_eq!(
            image_path_marker_in_text("[image_path:/tmp/a.png] older frames keep only this path")
                .as_deref(),
            Some("/tmp/a.png")
        );
        assert_eq!(
            image_path_marker_in_text("[image_path:review/s_0005.00.png]").as_deref(),
            Some("review/s_0005.00.png")
        );
        assert!(image_path_marker_in_text("plain text").is_none());
        assert!(image_path_marker_in_text("[image_path:]").is_none());
    }

    #[test]
    fn omitted_placeholder_text_is_detected_exactly() {
        assert!(is_omitted_image_placeholder_text(INLINE_IMAGE_OMITTED_TEXT));
        assert!(is_omitted_image_placeholder_text(&format!(
            "  {INLINE_IMAGE_OMITTED_TEXT}  "
        )));
        assert!(!is_omitted_image_placeholder_text(
            "[image_path:/tmp/a.png]"
        ));
        assert!(!is_omitted_image_placeholder_text("inline image omitted"));
    }

    #[test]
    fn sanitized_followup_keeps_path_hint_for_restore() {
        let mut message = json!({
            "role": "user",
            "content": [
                {"type": "text", "text": "prompt"},
                {"type": "text", "text": "[image_path:/tmp/a.png] older frames keep only this path"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
            ]
        });

        sanitize_inline_images_in_value(&mut message);

        let parts = message["content"].as_array().expect("content array");
        assert!(is_omitted_image_placeholder_text(
            parts[2]["text"].as_str().unwrap()
        ));
        assert_eq!(
            image_path_marker_in_text(parts[1]["text"].as_str().unwrap()).as_deref(),
            Some("/tmp/a.png")
        );
        assert!(!message.to_string().contains("data:image/png;base64"));
    }

    #[test]
    fn omitted_placeholder_path_is_not_a_source_path_hint() {
        let omitted = omitted_image_placeholder_with_path(Some("/tmp/old.png"));
        assert_eq!(
            image_path_marker_in_text(&omitted).as_deref(),
            Some("/tmp/old.png")
        );
        assert!(image_source_path_in_text(&omitted).is_none());

        let mut message = json!({
            "role": "user",
            "content": [
                {"type": "text", "text": omitted},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,BBBB"}}
            ]
        });
        sanitize_inline_images_in_value(&mut message);
        let parts = message["content"].as_array().expect("content array");
        assert_eq!(parts[1]["text"], INLINE_IMAGE_OMITTED_TEXT);
    }

    #[test]
    fn json_text_sanitizer_replaces_inline_data_before_parse() {
        let payload = r#"{"content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}],"tail":true}"#;

        let sanitized = sanitize_inline_image_data_urls_in_json_text(payload);

        assert!(matches!(sanitized, Cow::Owned(_)));
        assert!(!sanitized.contains("data:image/png;base64"));
        let parsed = serde_json::from_str::<Value>(sanitized.as_ref()).expect("valid json");
        assert_eq!(parsed["tail"], json!(true));
        assert!(parsed.to_string().contains("omitted-inline-image"));
    }

    #[test]
    fn json_text_sanitizer_replaces_escaped_slash_data_urls() {
        let payload = r#"{"url":"data:image\/png;base64,AAAA"}"#;

        let sanitized = sanitize_inline_image_data_urls_in_json_text(payload);

        assert!(matches!(sanitized, Cow::Owned(_)));
        assert!(!sanitized.contains("data:image"));
        let parsed = serde_json::from_str::<Value>(sanitized.as_ref()).expect("valid json");
        assert!(parsed.to_string().contains("image/png"));
    }

    #[test]
    fn json_text_sanitizer_leaves_plain_json_borrowed() {
        let payload = r#"{"content":"plain"}"#;

        let sanitized = sanitize_inline_image_data_urls_in_json_text(payload);

        assert!(matches!(sanitized, Cow::Borrowed(_)));
    }
}
