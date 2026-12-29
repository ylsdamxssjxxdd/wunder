//! 送入语音合成前的文本清理。
//!
//! 模型回复里常混有 emoji、Markdown 标记、代码块、链接和零宽字符，
//! 直接交给 TTS 会被逐符号读出来或导致韵律奇怪。这里把它们压成适合朗读的纯文本，
//! 同时保留正常的中英文与标点。

/// 清理文本供语音合成使用：
/// - 去掉围栏代码块、Markdown 强调/标题/列表/引用等标记；
/// - 链接只保留标题文字，裸 URL 和 HTML 标签去掉；
/// - 去掉 emoji、表情符号、控制字符和零宽字符；
/// - 换行转成停顿，压缩多余空白与重复逗号。
pub fn sanitize_for_speech(raw: &str) -> String {
    let lines = preprocess_lines(raw);
    let text = strip_markdown_links(&lines);
    let text = strip_html_tags(&text);
    let text = strip_bare_urls(&text);
    normalize_chars(&text)
}

fn preprocess_lines(raw: &str) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut in_fence = false;
    for line in raw.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            if !in_fence {
                kept.push(String::new());
            }
            continue;
        }
        if in_fence {
            continue;
        }
        let mut line = trimmed.to_string();
        // 标题：最多 6 个 # 后跟空白
        let heading_hashes = line.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&heading_hashes) {
            let rest = &line[heading_hashes..];
            if rest.starts_with(|c: char| c.is_whitespace()) {
                line = rest.trim_start().to_string();
            }
        }
        // 引用行可能多层
        while let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start().to_string();
        }
        // 列表标记
        for marker in ["- ", "* ", "+ "] {
            if let Some(rest) = line.strip_prefix(marker) {
                line = rest.to_string();
                break;
            }
        }
        if let Some((prefix, rest)) = split_numbered_marker(&line) {
            let _ = prefix;
            line = rest.to_string();
        }
        if is_horizontal_rule(&line) {
            continue;
        }
        kept.push(line);
    }
    kept.join("\n")
}

fn split_numbered_marker(line: &str) -> Option<(&str, &str)> {
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let bytes = line.as_bytes();
    if bytes.len() <= digits + 1 {
        return None;
    }
    let punct = bytes[digits];
    if punct != b'.' && punct != b')' {
        return None;
    }
    let rest = &line[digits + 1..];
    if !rest.starts_with(|c: char| c.is_whitespace()) {
        return None;
    }
    Some((&line[..digits + 1], rest.trim_start()))
}

fn is_horizontal_rule(line: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && compact
            .chars()
            .all(|c| matches!(c, '-' | '*' | '_' | '—' | '='))
}

fn strip_markdown_links(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let is_image = chars[i] == '!' && i + 1 < chars.len() && chars[i + 1] == '[';
        let open = if is_image { i + 1 } else { i };
        if chars[open] == '[' {
            if let Some((label, next)) = parse_link_at(&chars, open) {
                out.push_str(&strip_markdown_links(&label));
                i = next;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 解析 `[label](url)` / `[label][ref]`，返回标签文字和结束后的下标。
fn parse_link_at(chars: &[char], open: usize) -> Option<(String, usize)> {
    let mut depth = 0usize;
    let mut close = None;
    for (idx, ch) in chars.iter().enumerate().skip(open) {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let after = *chars.get(close + 1)?;
    let label: String = chars[open + 1..close].iter().collect();
    if after == '(' {
        let mut paren = 0usize;
        for (idx, ch) in chars.iter().enumerate().skip(close + 1) {
            match ch {
                '(' => paren += 1,
                ')' => {
                    paren = paren.saturating_sub(1);
                    if paren == 0 {
                        return Some((label, idx + 1));
                    }
                }
                _ => {}
            }
        }
        None
    } else if after == '[' {
        let end = chars
            .iter()
            .enumerate()
            .skip(close + 2)
            .find(|(_, ch)| **ch == ']')
            .map(|(idx, _)| idx + 1)?;
        Some((label, end))
    } else {
        None
    }
}

fn strip_html_tags(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            let next = chars.get(i + 1).copied();
            let tag_like = match next {
                Some('/') | Some('!') | Some('?') => true,
                Some(c) => c.is_ascii_alphabetic(),
                None => false,
            };
            if tag_like {
                if let Some(end) = chars
                    .iter()
                    .enumerate()
                    .skip(i + 1)
                    .take(512)
                    .find(|(_, ch)| **ch == '>')
                    .map(|(idx, _)| idx)
                {
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn strip_bare_urls(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if starts_with_ignore_case(&chars, i, "http://")
            || starts_with_ignore_case(&chars, i, "https://")
            || starts_with_ignore_case(&chars, i, "www.")
        {
            let mut j = i;
            while j < chars.len() && is_url_char(chars[j]) {
                j += 1;
            }
            // 去掉 URL 末尾粘着的句读，留给后续标点处理还原
            while j > i && matches!(chars[j - 1], '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']') {
                j -= 1;
            }
            if j == i {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            out.push(' ');
            i = j;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn is_url_char(ch: char) -> bool {
    ch.is_ascii_graphic() && !matches!(ch, '<' | '>' | '"' | '\'')
}

fn starts_with_ignore_case(chars: &[char], at: usize, needle: &str) -> bool {
    let mut idx = at;
    for expected in needle.chars() {
        let Some(actual) = chars.get(idx).copied() else {
            return false;
        };
        if !actual.eq_ignore_ascii_case(&expected) {
            return false;
        }
        idx += 1;
    }
    true
}

fn normalize_chars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    let mut pending_break = false;
    for ch in input.chars() {
        if ch == '\n' {
            pending_break = true;
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if should_drop_char(ch) {
            continue;
        }
        let ch = match ch {
            '*' | '`' | '~' | '#' | '\\' => continue,
            '_' => {
                pending_space = true;
                continue;
            }
            '|' => '，',
            other => other,
        };
        if pending_break {
            if let Some(last) = out.chars().last() {
                if !is_clause_end(last) {
                    push_weak_pause(&mut out, '，');
                }
            }
            pending_break = false;
            pending_space = false;
        } else if pending_space {
            if let Some(last) = out.chars().last() {
                if !last.is_whitespace() && !is_clause_end(last) && !is_no_leading_space(ch) {
                    out.push(' ');
                }
            }
            pending_space = false;
        }
        if is_weak_pause(ch) {
            if out.chars().last().is_some_and(is_weak_pause) {
                continue;
            }
            if out.chars().last().is_some_and(is_clause_end) {
                continue;
            }
        }
        out.push(ch);
    }
    trim_speech_text(out)
}

fn push_weak_pause(out: &mut String, pause: char) {
    if out.chars().last().is_some_and(is_weak_pause) {
        return;
    }
    out.push(pause);
}

fn is_weak_pause(ch: char) -> bool {
    matches!(ch, '，' | ',' | '、' | '；' | ';')
}

fn is_no_leading_space(ch: char) -> bool {
    matches!(
        ch,
        '。' | '！'
            | '？'
            | '，'
            | '、'
            | '；'
            | '：'
            | '…'
            | ','
            | '.'
            | '!'
            | '?'
            | ';'
            | ':'
            | ')'
            | ']'
            | '}'
            | '》'
            | '”'
    )
}

fn is_clause_end(ch: char) -> bool {
    matches!(
        ch,
        '。' | '！'
            | '？'
            | '!'
            | '?'
            | '…'
            | '：'
            | ':'
            | '，'
            | ','
            | '、'
            | '；'
            | ';'
            | '.'
            | '（'
            | '('
            | '《'
            | '“'
            | '"'
            | '\''
    )
}

fn trim_speech_text(text: String) -> String {
    let trimmed = text.trim();
    let start = trimmed
        .char_indices()
        .find(|(_, ch)| !is_weak_pause(*ch) && !ch.is_whitespace())
        .map(|(idx, _)| idx)
        .unwrap_or(trimmed.len());
    let mut result = trimmed[start..].trim_end().to_string();
    while result
        .chars()
        .last()
        .is_some_and(|ch| is_weak_pause(ch) || ch.is_whitespace())
    {
        result.pop();
    }
    result
}

fn should_drop_char(ch: char) -> bool {
    let code = ch as u32;
    matches!(
        code,
        // 控制字符
        0x0000..=0x0008
            | 0x000B
            | 0x000C
            | 0x000E..=0x001F
            | 0x007F..=0x009F
            // 版权、注册、商标等符号
            | 0x00A9
            | 0x00AE
            | 0x2122
            // 零宽、方向控制、BOM
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            // 变体选择符、组合用包围键帽、标签字符
            | 0xFE00..=0xFE0F
            | 0xE0100..=0xE01EF
            | 0x20E3
            | 0xE0020..=0xE007F
            // emoji 与常见装饰符号（含国旗、肤色修饰、箭头、框线、几何符号）
            | 0x1F000..=0x1FAFF
            | 0x2600..=0x27BF
            | 0x2B00..=0x2BFF
            | 0x2300..=0x23FF
            | 0x2500..=0x25FF
            | 0x2190..=0x21FF
    )
}

#[cfg(test)]
mod tests {
    use super::sanitize_for_speech;

    #[test]
    fn keeps_plain_chinese_and_punctuation() {
        assert_eq!(
            sanitize_for_speech("你好，今天天气不错！要出去走走吗？"),
            "你好，今天天气不错！要出去走走吗？"
        );
    }

    #[test]
    fn strips_emoji_and_variation_selectors() {
        assert_eq!(
            sanitize_for_speech("你好😀！今天🌧️不错👍🏻，❤️真的"),
            "你好！今天不错，真的"
        );
    }

    #[test]
    fn converts_markdown_to_speakable_text() {
        assert_eq!(
            sanitize_for_speech("## 标题\n**重点** 和 `code` 以及 [文档](https://example.com/a)"),
            "标题，重点 和 code 以及 文档"
        );
    }

    #[test]
    fn removes_fenced_code_blocks_but_keeps_surrounding_text() {
        assert_eq!(
            sanitize_for_speech(
                "先看代码：\n```rust\nfn main() { println!(\"hi\"); }\n```\n然后继续。"
            ),
            "先看代码：然后继续。"
        );
    }

    #[test]
    fn strips_lists_quotes_and_bare_urls() {
        assert_eq!(
            sanitize_for_speech(
                "> 引用一句\n- 第一项\n- 第二项\n详情见 https://example.com/path。"
            ),
            "引用一句，第一项，第二项，详情见。"
        );
    }

    #[test]
    fn removes_html_tags_and_control_chars() {
        assert_eq!(
            sanitize_for_speech("<b>加粗</b>\u{200b}文本\u{0007}结束"),
            "加粗文本结束"
        );
    }

    #[test]
    fn returns_empty_for_noise_only() {
        assert_eq!(sanitize_for_speech("😀🎉✨\n```\ncode\n```"), "");
    }
}
