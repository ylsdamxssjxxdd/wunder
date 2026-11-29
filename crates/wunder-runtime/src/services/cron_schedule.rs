use anyhow::{anyhow, Result};
use chrono::{DateTime, Local, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Utc};

pub const MIN_EVERY_MS: i64 = 1_000;
pub const MAX_EVERY_MS: i64 = 86_400_000;
pub const MAX_AT_HORIZON_SECS: i64 = 365 * 24 * 3600;
pub const MAX_NAME_LEN: usize = 128;
pub const MAX_MESSAGE_LEN: usize = 16_384;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedScheduleText {
    EveryMs(i64),
    Cron(String),
    /// One-shot delay measured from the moment the job is created, e.g.
    /// `3 分钟后` / `in 30 minutes`. The caller converts it into an absolute
    /// `at` time, so the parser itself stays clock-free.
    AfterMs(i64),
    /// One-shot absolute time already normalized to RFC 3339 in UTC, e.g.
    /// `2027-06-01T09:00:00+08:00` or `2027-06-01 09:00` (local time).
    At(String),
}

pub fn parse_schedule_text(input: &str) -> Result<ParsedScheduleText> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(anyhow!("schedule text empty"));
    }
    // Chinese descriptions are normalized into the same English internal
    // grammar, so every downstream rule stays single-sourced.
    let normalized = normalize_localized_schedule_text(raw);
    let effective = normalized.as_deref().unwrap_or(raw);
    let lowered = effective.to_lowercase();

    if is_cron_expr(effective) {
        return Ok(ParsedScheduleText::Cron(effective.to_string()));
    }

    // One-shot delays come first: `3 分钟后` must not be mistaken for the
    // recurring `每 3 分钟`, and `in 30 minutes` must not reach the every-parser.
    if let Some(ms) = parse_relative_delay(raw)? {
        return Ok(ParsedScheduleText::AfterMs(ms));
    }

    // Absolute one-shot time: ISO 8601 with or without an offset, plus the
    // local `YYYY-MM-DD HH:MM[:SS]` spelling people actually type.
    if let Some(at) = parse_absolute_time(effective) {
        return Ok(ParsedScheduleText::At(at));
    }

    if let Some(parsed) = parse_every_expression(&lowered)? {
        return Ok(ParsedScheduleText::EveryMs(parsed));
    }

    if let Some(expr) = parse_daily_weekly(&lowered)? {
        return Ok(ParsedScheduleText::Cron(expr));
    }

    if let Some(expr) = parse_simple_keywords(&lowered)? {
        return Ok(ParsedScheduleText::Cron(expr));
    }

    Err(anyhow!(
        "unsupported schedule text: {raw}. Recurring: 'every 5 minutes' / '每 5 分钟' / 'daily at 9am' / '每天 09:00' / '每周一 10:30' / '每月 5 日 09:00' / '每年 1 月 1 日 09:00' / cron such as '0 9 1 * *'. One-shot: '3 分钟后' / 'in 30 minutes' / an absolute time such as '2027-06-01T09:00:00Z' or '2027-06-01 09:00' (local)"
    ))
}

/// Parse an absolute one-shot time into RFC 3339 (UTC).
///
/// Accepts `2027-06-01T09:00:00Z`, any explicit offset, the naive
/// `YYYY-MM-DDTHH:MM[:SS]` / `YYYY-MM-DD HH:MM[:SS]` spellings (read as local
/// time, which is what a user means) and a bare date (midnight local).
fn parse_absolute_time(input: &str) -> Option<String> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Some(parsed.with_timezone(&Utc).to_rfc3339());
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M:%S",
        "%Y/%m/%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, format) {
            return local_time_to_rfc3339(naive);
        }
    }
    for format in ["%Y-%m-%d", "%Y/%m/%d"] {
        if let Ok(date) = NaiveDate::parse_from_str(text, format) {
            return date.and_hms_opt(0, 0, 0).and_then(local_time_to_rfc3339);
        }
    }
    None
}

fn local_time_to_rfc3339(naive: NaiveDateTime) -> Option<String> {
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt.with_timezone(&Utc).to_rfc3339()),
        // A DST fold maps one wall-clock time to two instants; the earlier one
        // is the conventional pick.
        LocalResult::Ambiguous(earlier, _) => Some(earlier.with_timezone(&Utc).to_rfc3339()),
        LocalResult::None => None,
    }
}

/// Parse a one-shot delay: `3 分钟后`, `2 小时之后`, `in 30 minutes`,
/// `after 90s`. Returns `None` when the text is not a delay expression.
fn parse_relative_delay(input: &str) -> Result<Option<i64>> {
    let compact: String = input.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact.is_empty() {
        return Ok(None);
    }
    if let Some(stripped) = compact
        .strip_suffix("之后")
        .or_else(|| compact.strip_suffix("后"))
    {
        if let Some(ms) = parse_delay_amount(stripped)? {
            return Ok(Some(ms));
        }
    }
    let lowered = compact.to_lowercase();
    for prefix in ["in", "after"] {
        let Some(rest) = lowered.strip_prefix(prefix) else {
            continue;
        };
        if let Some(ms) = parse_delay_amount(rest)? {
            return Ok(Some(ms));
        }
    }
    Ok(None)
}

fn parse_delay_amount(text: &str) -> Result<Option<i64>> {
    let digits: String = text.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return Ok(None);
    }
    let unit = &text[digits.len()..];
    let unit_ms = match unit {
        "秒" | "秒钟" | "s" | "sec" | "secs" | "second" | "seconds" => 1_000,
        "分钟" | "分" | "m" | "min" | "mins" | "minute" | "minutes" => 60_000,
        "小时" | "钟头" | "个小时" | "h" | "hr" | "hrs" | "hour" | "hours" => 3_600_000,
        "天" | "日" | "d" | "day" | "days" => 86_400_000,
        _ => return Ok(None),
    };
    let value: i64 = digits
        .parse()
        .map_err(|_| anyhow!("invalid schedule delay: {digits}"))?;
    if value <= 0 {
        return Err(anyhow!("schedule delay must be positive"));
    }
    let ms = value.saturating_mul(unit_ms);
    if ms > MAX_AT_HORIZON_SECS * 1_000 {
        return Err(anyhow!(
            "schedule delay too far in the future (max {MAX_AT_HORIZON_SECS}s)"
        ));
    }
    Ok(Some(ms))
}

/// Translate common Chinese schedule phrases into the English grammar the
/// existing parsers already understand, so there is one source of truth for
/// cron/every conversion. `None` leaves ASCII input on the original path.
fn normalize_localized_schedule_text(raw: &str) -> Option<String> {
    if raw.is_ascii() {
        return None;
    }
    let compact: String = raw.chars().filter(|ch| !ch.is_whitespace()).collect();

    // Weekly at a fixed time, e.g. 每周一 09:00 / 星期三 9点 / 周天 20:30.
    for (label, day) in [
        ("每周一", "1"),
        ("每周二", "2"),
        ("每周三", "3"),
        ("每周四", "4"),
        ("每周五", "5"),
        ("每周六", "6"),
        ("每周日", "0"),
        ("每周天", "0"),
        ("星期一", "1"),
        ("星期二", "2"),
        ("星期三", "3"),
        ("星期四", "4"),
        ("星期五", "5"),
        ("星期六", "6"),
        ("星期日", "0"),
        ("星期天", "0"),
        ("周一", "1"),
        ("周二", "2"),
        ("周三", "3"),
        ("周四", "4"),
        ("周五", "5"),
        ("周六", "6"),
        ("周日", "0"),
        ("周天", "0"),
    ] {
        if let Some(rest) = compact.strip_prefix(label) {
            let (hour, minute) = normalize_cjk_time(rest)?;
            return Some(format!("{minute} {hour} * * {day}"));
        }
    }

    // Yearly / monthly on a fixed day of the month, with an optional time:
    // 每年 1 月 1 日 09:00 / 每月 5 号 8:30.
    if let Some(expr) = normalize_calendar_day(&compact) {
        return Some(expr);
    }

    // Daily / working days / weekends at a fixed time.
    for (labels, prefix) in [
        (&["每天", "每日"][..], "daily at "),
        (&["工作日", "每个工作日", "周一至周五"][..], "weekdays at "),
        (&["周末", "每周末"][..], "weekends at "),
    ] {
        for label in labels {
            if let Some(rest) = compact.strip_prefix(label) {
                if rest.is_empty() {
                    continue;
                }
                let (hour, minute) = normalize_cjk_time(rest)?;
                return Some(format!("{prefix}{hour:02}:{minute:02}"));
            }
        }
    }

    let bare = match compact.as_str() {
        "每小时" | "每小时一次" => Some("hourly"),
        "每天" | "每日" => Some("daily"),
        "每周" | "每星期" => Some("weekly"),
        "每月" | "每个月" => Some("monthly"),
        "每年" => Some("yearly"),
        "工作日" | "每个工作日" => Some("weekdays at 09:00"),
        "周末" | "每周末" => Some("weekends at 09:00"),
        _ => None,
    };
    if let Some(expr) = bare {
        return Some(expr.to_string());
    }

    // Recurring intervals, e.g. 每 5 分钟 / 每隔 30 秒 / 每 2 小时.
    let interval = compact
        .strip_prefix("每隔")
        .or_else(|| compact.strip_prefix("每"))?;
    let digits: String = interval
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    let unit = match &interval[digits.len()..] {
        "秒" | "秒钟" => "seconds",
        "分钟" | "分" => "minutes",
        "小时" | "钟头" | "个小时" => "hours",
        "天" | "日" => "days",
        _ => return None,
    };
    Some(format!("every {digits} {unit}"))
}

/// Yearly (`每年1月1日`) and monthly (`每月5号`) days, with an optional clock
/// time. Returned as a cron expression so downstream code keeps one format.
fn normalize_calendar_day(compact: &str) -> Option<String> {
    if let Some(rest) = compact.strip_prefix("每年") {
        let (month, rest) = take_number(rest)?;
        let rest = rest.strip_prefix('月')?;
        let (day, rest) = take_number(rest)?;
        let rest = strip_day_suffix(rest);
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        let (hour, minute) = normalize_optional_time(rest)?;
        return Some(format!("{minute} {hour} {day} {month} *"));
    }
    let rest = compact
        .strip_prefix("每月")
        .or_else(|| compact.strip_prefix("每个月"))?;
    let (day, rest) = take_number(rest)?;
    if !(1..=31).contains(&day) {
        return None;
    }
    let (hour, minute) = normalize_optional_time(strip_day_suffix(rest))?;
    Some(format!("{minute} {hour} {day} * *"))
}

/// `日` / `号` are optional day markers; anything else is the time part.
fn strip_day_suffix(text: &str) -> &str {
    text.strip_prefix('日')
        .or_else(|| text.strip_prefix('号'))
        .unwrap_or(text)
}

/// An empty tail means midnight; otherwise it must parse as a clock time.
fn normalize_optional_time(text: &str) -> Option<(u32, u32)> {
    if text.trim().is_empty() {
        return Some((0, 0));
    }
    normalize_cjk_time(text)
}

fn take_number(input: &str) -> Option<(u32, &str)> {
    let digits: String = input.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let value = digits.parse::<u32>().ok()?;
    Some((value, &input[digits.len()..]))
}

/// Parse `HH:MM`, `H点`, `H点M分`, `H点半`, and 上午/下午 prefixes into a
/// 24-hour (hour, minute) pair. Full-width digits and colons are normalized.
fn normalize_cjk_time(text: &str) -> Option<(u32, u32)> {
    let mut value = text.trim().to_string();
    let mut pm = false;
    for prefix in ["下午", "晚上", "傍晚"] {
        if let Some(rest) = value.strip_prefix(prefix) {
            pm = true;
            value = rest.to_string();
            break;
        }
    }
    for prefix in ["上午", "早上", "早晨", "凌晨"] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest.to_string();
            break;
        }
    }
    let value: String = value
        .chars()
        .map(|ch| match ch {
            '０'..='９' => (ch as u32 - '０' as u32 + '0' as u32) as u8 as char,
            '：' => ':',
            _ => ch,
        })
        .collect();
    let value = value.trim();
    let (hour, minute) = if let Some((hours, minutes)) = value.split_once(':') {
        (hours.parse::<u32>().ok()?, minutes.parse::<u32>().ok()?)
    } else if let Some((hours, rest)) = value.split_once('点') {
        let hour = hours.parse::<u32>().ok()?;
        let rest = rest.trim_end_matches('分');
        let minute = match rest {
            "" => 0,
            "半" => 30,
            other => other.parse::<u32>().ok()?,
        };
        (hour, minute)
    } else {
        return None;
    };
    let hour = if pm && hour < 12 { hour + 12 } else { hour };
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

pub fn validate_cron_expr(expr: &str) -> Result<()> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("cron expression must not be empty"));
    }
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    if !(5..=7).contains(&fields.len()) {
        return Err(anyhow!(
            "cron expression must have 5-7 fields (got {}): \"{}\"",
            fields.len(),
            trimmed
        ));
    }
    for (idx, field) in fields.iter().enumerate() {
        if field.is_empty() {
            return Err(anyhow!("cron field {idx} is empty"));
        }
        if !field
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '*' | '/' | '-' | ',' | '?'))
        {
            return Err(anyhow!(
                "cron field {idx} has unsupported characters: \"{}\"",
                field
            ));
        }
    }
    Ok(())
}

pub fn normalize_every_ms(value: i64) -> Result<i64> {
    let ms = value.max(MIN_EVERY_MS);
    if ms > MAX_EVERY_MS {
        return Err(anyhow!(
            "schedule.every_ms too large ({ms}, max {MAX_EVERY_MS})"
        ));
    }
    if ms <= 0 {
        return Err(anyhow!("schedule.every_ms must be positive"));
    }
    Ok(ms)
}

pub fn validate_schedule_at(at: DateTime<Utc>, now: DateTime<Utc>) -> Result<()> {
    if at <= now {
        return Err(anyhow!("schedule.at must be in the future"));
    }
    let delta = (at - now).num_seconds();
    if delta > MAX_AT_HORIZON_SECS {
        return Err(anyhow!(
            "schedule.at too far in the future (max {MAX_AT_HORIZON_SECS}s)"
        ));
    }
    Ok(())
}

pub fn validate_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("name must not be empty"));
    }
    if trimmed.chars().count() > MAX_NAME_LEN {
        return Err(anyhow!(
            "name too long ({} chars, max {MAX_NAME_LEN})",
            trimmed.chars().count()
        ));
    }
    Ok(())
}

pub fn validate_message(message: &str) -> Result<()> {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("payload.message must not be empty"));
    }
    if trimmed.chars().count() > MAX_MESSAGE_LEN {
        return Err(anyhow!(
            "payload.message too long ({} chars, max {MAX_MESSAGE_LEN})",
            trimmed.chars().count()
        ));
    }
    Ok(())
}

fn is_cron_expr(input: &str) -> bool {
    let trimmed = input.trim();
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    if !(5..=7).contains(&fields.len()) {
        return false;
    }
    fields.iter().all(|field| {
        !field.is_empty()
            && field
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '*' | '/' | '-' | ',' | '?'))
    })
}

fn parse_every_expression(input: &str) -> Result<Option<i64>> {
    let Some(rest) = input.strip_prefix("every ") else {
        return Ok(None);
    };
    let rest = rest.trim();
    if rest == "second" || rest == "1 second" {
        return Ok(Some(1_000));
    }
    if rest == "minute" || rest == "1 minute" {
        return Ok(Some(60_000));
    }
    if rest == "hour" || rest == "1 hour" {
        return Ok(Some(3_600_000));
    }
    if rest == "day" || rest == "1 day" {
        return Ok(Some(86_400_000));
    }
    if let Some(value) = parse_unit_suffix(rest, "seconds", 1_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "second", 1_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "secs", 1_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "sec", 1_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "minutes", 60_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "minute", 60_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "mins", 60_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "min", 60_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "hours", 3_600_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "hour", 3_600_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "days", 86_400_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "day", 86_400_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "s", 1_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "m", 60_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "h", 3_600_000)? {
        return Ok(Some(value));
    }
    if let Some(value) = parse_unit_suffix(rest, "d", 86_400_000)? {
        return Ok(Some(value));
    }
    Ok(None)
}

fn parse_unit_suffix(input: &str, suffix: &str, unit_ms: i64) -> Result<Option<i64>> {
    let Some(value) = input.strip_suffix(suffix) else {
        return Ok(None);
    };
    let raw = value.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let parsed: i64 = raw
        .parse()
        .map_err(|_| anyhow!("invalid schedule number: {raw}"))?;
    if parsed <= 0 {
        return Err(anyhow!("schedule value must be positive"));
    }
    Ok(Some(parsed.saturating_mul(unit_ms)))
}

fn parse_daily_weekly(input: &str) -> Result<Option<String>> {
    if let Some(time_str) = input.strip_prefix("daily at ") {
        let (hour, minute) = parse_time_to_hour_min(time_str)?;
        return Ok(Some(format!("{minute} {hour} * * *")));
    }
    if let Some(time_str) = input.strip_prefix("weekdays at ") {
        let (hour, minute) = parse_time_to_hour_min(time_str)?;
        return Ok(Some(format!("{minute} {hour} * * 1-5")));
    }
    if let Some(time_str) = input.strip_prefix("weekends at ") {
        let (hour, minute) = parse_time_to_hour_min(time_str)?;
        return Ok(Some(format!("{minute} {hour} * * 0,6")));
    }
    Ok(None)
}

fn parse_simple_keywords(input: &str) -> Result<Option<String>> {
    let expr = match input {
        "hourly" => "0 * * * *",
        "daily" => "0 0 * * *",
        "weekly" => "0 0 * * 0",
        "monthly" => "0 0 1 * *",
        "yearly" | "annually" => "0 0 1 1 *",
        _ => return Ok(None),
    };
    Ok(Some(expr.to_string()))
}

fn parse_time_to_hour_min(value: &str) -> Result<(u32, u32)> {
    let mut s = value.trim().to_lowercase();
    let mut is_pm = false;
    let mut is_am = false;
    if let Some(rest) = s.strip_suffix("am") {
        is_am = true;
        s = rest.trim().to_string();
    } else if let Some(rest) = s.strip_suffix("pm") {
        is_pm = true;
        s = rest.trim().to_string();
    }

    let (hour, minute) = if let Some((h, m)) = s.split_once(':') {
        let hour: u32 = h
            .trim()
            .parse()
            .map_err(|_| anyhow!("invalid time: {value}"))?;
        let minute: u32 = m
            .trim()
            .parse()
            .map_err(|_| anyhow!("invalid time: {value}"))?;
        (hour, minute)
    } else {
        let hour: u32 = s
            .trim()
            .parse()
            .map_err(|_| anyhow!("invalid time: {value}"))?;
        (hour, 0)
    };

    if minute > 59 {
        return Err(anyhow!("invalid minute: {minute}"));
    }

    let hour = if is_am || is_pm {
        if hour == 0 || hour > 12 {
            return Err(anyhow!("invalid hour: {hour}"));
        }
        match (is_am, is_pm, hour) {
            (true, _, 12) => 0,
            (_, true, 12) => 12,
            (true, _, _) => hour,
            (_, true, _) => hour + 12,
            _ => hour,
        }
    } else {
        if hour > 23 {
            return Err(anyhow!("invalid hour: {hour}"));
        }
        hour
    };

    Ok((hour, minute))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_schedule_text_every() {
        assert_eq!(
            parse_schedule_text("every 5 minutes").unwrap(),
            ParsedScheduleText::EveryMs(300_000)
        );
        assert_eq!(
            parse_schedule_text("every 2h").unwrap(),
            ParsedScheduleText::EveryMs(7_200_000)
        );
    }

    #[test]
    fn test_parse_schedule_text_daily() {
        assert_eq!(
            parse_schedule_text("daily at 9am").unwrap(),
            ParsedScheduleText::Cron("0 9 * * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("weekdays at 6:30pm").unwrap(),
            ParsedScheduleText::Cron("30 18 * * 1-5".to_string())
        );
    }

    #[test]
    fn test_parse_schedule_text_chinese() {
        assert_eq!(
            parse_schedule_text("每天 09:00").unwrap(),
            ParsedScheduleText::Cron("0 9 * * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每天9点").unwrap(),
            ParsedScheduleText::Cron("0 9 * * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每天下午3点半").unwrap(),
            ParsedScheduleText::Cron("30 15 * * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每天 ２０:３０").unwrap(),
            ParsedScheduleText::Cron("30 20 * * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("工作日 18:30").unwrap(),
            ParsedScheduleText::Cron("30 18 * * 1-5".to_string())
        );
        assert_eq!(
            parse_schedule_text("每周一 10:30").unwrap(),
            ParsedScheduleText::Cron("30 10 * * 1".to_string())
        );
        assert_eq!(
            parse_schedule_text("每周日 20:30").unwrap(),
            ParsedScheduleText::Cron("30 20 * * 0".to_string())
        );
        assert_eq!(
            parse_schedule_text("每 5 分钟").unwrap(),
            ParsedScheduleText::EveryMs(300_000)
        );
        assert_eq!(
            parse_schedule_text("每隔 30 秒").unwrap(),
            ParsedScheduleText::EveryMs(30_000)
        );
        assert_eq!(
            parse_schedule_text("每 2 小时").unwrap(),
            ParsedScheduleText::EveryMs(7_200_000)
        );
        assert_eq!(
            parse_schedule_text("每小时").unwrap(),
            ParsedScheduleText::Cron("0 * * * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每天").unwrap(),
            ParsedScheduleText::Cron("0 0 * * *".to_string())
        );
        assert!(parse_schedule_text("随便什么时候").is_err());
    }

    #[test]
    fn test_parse_schedule_text_calendar_days() {
        assert_eq!(
            parse_schedule_text("每年 1 月 1 日 09:00").unwrap(),
            ParsedScheduleText::Cron("0 9 1 1 *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每年1月1号").unwrap(),
            ParsedScheduleText::Cron("0 0 1 1 *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每月 5 日 08:30").unwrap(),
            ParsedScheduleText::Cron("30 8 5 * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每月15号下午3点").unwrap(),
            ParsedScheduleText::Cron("0 15 15 * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每月").unwrap(),
            ParsedScheduleText::Cron("0 0 1 * *".to_string())
        );
        assert_eq!(
            parse_schedule_text("每年").unwrap(),
            ParsedScheduleText::Cron("0 0 1 1 *".to_string())
        );
        assert_eq!(
            parse_schedule_text("yearly").unwrap(),
            ParsedScheduleText::Cron("0 0 1 1 *".to_string())
        );
        // An impossible day must not silently become the 1st.
        assert!(parse_schedule_text("每月 32 日 09:00").is_err());
    }

    #[test]
    fn test_parse_schedule_text_cron() {
        assert_eq!(
            parse_schedule_text("0 */5 * * *").unwrap(),
            ParsedScheduleText::Cron("0 */5 * * *".to_string())
        );
    }

    #[test]
    fn test_parse_schedule_text_one_shot_delay() {
        assert_eq!(
            parse_schedule_text("3 分钟后").unwrap(),
            ParsedScheduleText::AfterMs(180_000)
        );
        assert_eq!(
            parse_schedule_text("2 小时之后").unwrap(),
            ParsedScheduleText::AfterMs(7_200_000)
        );
        assert_eq!(
            parse_schedule_text("in 30 minutes").unwrap(),
            ParsedScheduleText::AfterMs(1_800_000)
        );
        assert_eq!(
            parse_schedule_text("after 90s").unwrap(),
            ParsedScheduleText::AfterMs(90_000)
        );
        // Recurring forms must keep their own meaning.
        assert_eq!(
            parse_schedule_text("每 5 分钟").unwrap(),
            ParsedScheduleText::EveryMs(300_000)
        );
        assert_eq!(
            parse_schedule_text("every 5 minutes").unwrap(),
            ParsedScheduleText::EveryMs(300_000)
        );
    }

    #[test]
    fn test_parse_schedule_text_absolute_time() {
        assert_eq!(
            parse_schedule_text("2027-06-01T09:00:00Z").unwrap(),
            ParsedScheduleText::At("2027-06-01T09:00:00+00:00".to_string())
        );
        assert_eq!(
            parse_schedule_text("2027-06-01T09:00:00+08:00").unwrap(),
            ParsedScheduleText::At("2027-06-01T01:00:00+00:00".to_string())
        );
        // Naive local spellings keep the wall-clock time and only convert zone.
        let local = parse_schedule_text("2027-06-01 09:00").unwrap();
        let ParsedScheduleText::At(at) = local else {
            panic!("expected absolute time, got {local:?}");
        };
        let parsed = DateTime::parse_from_rfc3339(&at).unwrap();
        assert_eq!(
            parsed
                .with_timezone(&Local)
                .format("%Y-%m-%dT%H:%M")
                .to_string(),
            "2027-06-01T09:00"
        );
        assert!(parse_absolute_time("2027-06-01").is_some());
        assert!(parse_absolute_time("tomorrow").is_none());
        assert!(parse_absolute_time("0 9 1 6 *").is_none());
        // Recurring wording must not be hijacked by the absolute parser.
        assert_eq!(
            parse_schedule_text("每天 09:00").unwrap(),
            ParsedScheduleText::Cron("0 9 * * *".to_string())
        );
    }

    #[test]
    fn test_validate_cron_expr() {
        assert!(validate_cron_expr("0 */5 * * *").is_ok());
        assert!(validate_cron_expr("bad cron").is_err());
    }
}
