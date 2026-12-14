//! The command-line question panel and its staged answers.

use super::{LogKind, TuiApp};
use crate::locale::tr;
use crate::tui::thread_registry::ThreadRunState;
use crate::tui::ui::centered_picker::{BodyLine, CenteredListSpec, PickerRow, MAX_VISIBLE_ROWS};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
struct InquiryRoute {
    label: String,
    description: Option<String>,
    recommended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InquiryQuestion {
    question: String,
    routes: Vec<InquiryRoute>,
    multiple: bool,
}

#[derive(Debug, Clone, Default)]
struct InquiryAnswer {
    picks: Vec<usize>,
    // A confirmed answer with no picks represents an explicit skip.
    confirmed: bool,
}

#[derive(Debug, Clone)]
pub(super) struct InquiryPanelState {
    pub(super) inquiry_turn_id: Option<String>,
    questions: Vec<InquiryQuestion>,
    answers: Vec<InquiryAnswer>,
    question_index: usize,
    route_index: usize,
    editing_reply: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum InquiryAction {
    Handled,
    Submit,
}

impl InquiryPanelState {
    fn new(inquiry_turn_id: Option<String>, questions: Vec<InquiryQuestion>) -> Self {
        let answers = vec![InquiryAnswer::default(); questions.len()];
        let mut panel = Self {
            inquiry_turn_id,
            questions,
            answers,
            question_index: 0,
            route_index: 0,
            editing_reply: false,
        };
        panel.focus_question(0);
        panel
    }

    fn focus_question(&mut self, index: usize) {
        self.question_index = index;
        self.route_index = self.answers[index]
            .picks
            .first()
            .copied()
            .unwrap_or_else(|| {
                self.questions[index]
                    .routes
                    .iter()
                    .position(|route| route.recommended)
                    .unwrap_or(0)
            });
    }

    fn route_offset(&self, question_index: usize) -> usize {
        self.questions[..question_index]
            .iter()
            .map(|q| q.routes.len())
            .sum()
    }

    fn route_at(&self, mut index: usize) -> Option<(usize, usize)> {
        for (question_index, question) in self.questions.iter().enumerate() {
            if index < question.routes.len() {
                return Some((question_index, index));
            }
            index -= question.routes.len();
        }
        None
    }

    fn mark_current(&mut self) {
        let answer = &mut self.answers[self.question_index];
        answer.confirmed = false;
        if self.questions[self.question_index].multiple {
            if let Some(index) = answer
                .picks
                .iter()
                .position(|route| *route == self.route_index)
            {
                answer.picks.remove(index);
                return;
            }
        } else {
            answer.picks.clear();
        }
        answer.picks.push(self.route_index);
    }

    fn confirm_current(&mut self, skip: bool) -> InquiryAction {
        let answer = &mut self.answers[self.question_index];
        if skip {
            answer.picks.clear();
        } else if answer.picks.is_empty() && !answer.confirmed {
            answer.picks.push(self.route_index);
        }
        answer.confirmed = true;
        let total = self.questions.len();
        if let Some(next) = (1..total)
            .map(|step| (self.question_index + step) % total)
            .find(|&index| !self.answers[index].confirmed)
        {
            self.focus_question(next);
            InquiryAction::Handled
        } else {
            InquiryAction::Submit
        }
    }
}

impl TuiApp {
    pub(super) fn inquiry_key_hint(&self) -> String {
        tr(
            &self.display_language,
            "↑↓ 移动 · ←→ 切题 · 空格 标记 · 回车 确认 · Esc 文本作答",
            "↑↓ move · ←→ switch · Space mark · Enter confirm · Esc text reply",
        )
    }

    pub(super) fn inquiry_options_visible(&self) -> bool {
        self.input.is_empty()
            && self
                .active_inquiry_panel
                .as_ref()
                .is_some_and(|panel| !panel.editing_reply)
    }

    pub fn inquiry_modal_spec(&self) -> Option<CenteredListSpec> {
        if !self.inquiry_options_visible() {
            return None;
        }
        let panel = self.active_inquiry_panel.as_ref()?;
        let index = panel.question_index;
        let question = &panel.questions[index];
        let answer = &panel.answers[index];
        let total = panel.questions.len();
        let offset = panel.route_offset(index);
        let language = &self.display_language;
        let mut label = if total > 1 {
            self.format_inquiry_question_label(index, total, &question.question)
        } else {
            question.question.clone()
        };
        match (answer.confirmed, answer.picks.is_empty()) {
            (true, true) => label.push_str(&tr(language, "（无偏好）", " (no preference)")),
            (true, false) => label.push_str(&tr(language, "（已确认）", " (confirmed)")),
            (false, false) => label.push_str(&tr(language, "（待确认）", " (unconfirmed)")),
            (false, true) => {}
        }
        let rows = question
            .routes
            .iter()
            .enumerate()
            .map(|(index, route)| {
                let mut name = route.label.clone();
                if route.recommended {
                    name.push_str(&tr(language, "（推荐）", " (recommended)"));
                }
                if answer.picks.contains(&index) {
                    name.insert_str(0, "✓ ");
                }
                PickerRow::numbered(offset + index, name, route.description.clone())
            })
            .collect();
        let confirmed = panel
            .answers
            .iter()
            .filter(|answer| answer.confirmed)
            .count();
        let submit = confirmed == total || (confirmed + 1 == total && !answer.confirmed);
        let keys = match (total > 1, submit) {
            (true, true) => tr(
                language,
                "回车 提交 · ←→ 切题 · Esc 文本",
                "Enter submit · ←→ switch · Esc text",
            ),
            (true, false) => tr(
                language,
                "回车 确认 · ←→ 切题 · Esc 文本",
                "Enter confirm · ←→ switch · Esc text",
            ),
            (false, _) => tr(language, "回车 提交 · Esc 文本", "Enter submit · Esc text"),
        };
        let footer_note = match (total > 1, question.multiple) {
            (true, true) => Some(tr(
                language,
                &format!("{confirmed}/{total} 题已确认 · 空格 标记多选"),
                &format!("{confirmed}/{total} confirmed · Space marks choices"),
            )),
            (true, false) => Some(tr(
                language,
                &format!("{confirmed}/{total} 题已确认"),
                &format!("{confirmed}/{total} confirmed"),
            )),
            (false, true) => Some(tr(language, "空格 标记多选", "Space marks choices")),
            (false, false) => None,
        };
        Some(CenteredListSpec {
            title: tr(language, "需要你的选择", "Your input is needed"),
            subtitle: None,
            body: vec![BodyLine::accent(label)],
            rows,
            selected: panel.route_index,
            footer_note,
            footer_hint: Some(keys),
            max_visible_rows: MAX_VISIBLE_ROWS,
        })
    }

    pub(super) fn activate_inquiry_panel(&mut self, mut panel: InquiryPanelState, emit_log: bool) {
        if let Some(existing) = self.active_inquiry_panel.as_mut() {
            let both_identified =
                existing.inquiry_turn_id.is_some() && panel.inquiry_turn_id.is_some();
            let is_duplicate = existing.questions == panel.questions
                && (!both_identified || existing.inquiry_turn_id == panel.inquiry_turn_id);
            if is_duplicate {
                if existing.inquiry_turn_id.is_none() {
                    existing.inquiry_turn_id = panel.inquiry_turn_id.take();
                }
                return;
            }
        }
        if panel.inquiry_turn_id.is_some()
            && self
                .queued_prompts
                .iter()
                .any(|queued| queued.inquiry_turn_id == panel.inquiry_turn_id)
        {
            return;
        }
        self.thread_registry
            .set_status(&self.session_id, ThreadRunState::NeedsYou);
        if emit_log {
            self.show_inquiry_panel_prompt(&panel);
        }
        self.active_inquiry_panel = Some(panel);
    }

    pub(super) fn try_handle_inquiry_panel_navigation_key(
        &mut self,
        key: KeyEvent,
    ) -> Option<InquiryAction> {
        let panel = self.active_inquiry_panel.as_mut()?;
        if !self.input.is_empty() {
            return None;
        }
        let plain = key.modifiers.is_empty();
        if plain && key.code == KeyCode::Esc {
            if key.kind == KeyEventKind::Press {
                panel.editing_reply = !panel.editing_reply;
            }
            return Some(InquiryAction::Handled);
        }
        if panel.editing_reply {
            return None;
        }
        let press = key.kind == KeyEventKind::Press;
        if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char(']') {
            return Some(if press {
                panel.confirm_current(true)
            } else {
                InquiryAction::Handled
            });
        }
        if !plain {
            return None;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                panel.route_index = panel.route_index.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let last = panel.questions[panel.question_index].routes.len() - 1;
                panel.route_index = (panel.route_index + 1).min(last);
            }
            KeyCode::Left | KeyCode::PageUp | KeyCode::Char('h') if panel.questions.len() > 1 => {
                if panel.question_index > 0 {
                    panel.focus_question(panel.question_index - 1);
                }
            }
            KeyCode::Right | KeyCode::PageDown | KeyCode::Char('l')
                if panel.questions.len() > 1 =>
            {
                if panel.question_index + 1 < panel.questions.len() {
                    panel.focus_question(panel.question_index + 1);
                }
            }
            KeyCode::Left | KeyCode::Right => {}
            KeyCode::Enter if press => return Some(panel.confirm_current(false)),
            KeyCode::Enter => {}
            KeyCode::Backspace | KeyCode::Delete => {
                panel.answers[panel.question_index] = InquiryAnswer::default();
            }
            KeyCode::Char(' ') => {
                if press {
                    panel.mark_current();
                }
            }
            KeyCode::Char(digit @ '1'..='9') => {
                if press {
                    if let Some((question, route)) = panel.route_at(digit as usize - '1' as usize) {
                        panel.question_index = question;
                        panel.route_index = route;
                        panel.mark_current();
                    }
                }
            }
            _ => return None,
        }
        Some(InquiryAction::Handled)
    }

    /// Build the reply without consuming the draft. The send path drops the panel
    /// only after validation, preserving picks on errors and when opening a command.
    pub(super) fn format_inquiry_reply(
        &self,
        input: &str,
        submit_choices: bool,
    ) -> Result<Option<String>, String> {
        let Some(panel) = self.active_inquiry_panel.as_ref() else {
            return Ok(None);
        };
        let language = &self.display_language;
        let mut picks: Vec<_> = panel
            .answers
            .iter()
            .map(|answer| answer.picks.clone())
            .collect();
        let mut note = input;
        if !submit_choices && !input.is_empty() {
            let mut tokens = input
                .split(|ch: char| {
                    ch.is_whitespace() || matches!(ch, ',' | '，' | '、' | ';' | '；')
                })
                .filter(|token| !token.is_empty())
                .peekable();
            if tokens.peek().is_some()
                && tokens
                    .clone()
                    .all(|token| token.bytes().all(|b| b.is_ascii_digit()))
            {
                let mut typed = vec![Vec::new(); panel.questions.len()];
                for token in tokens {
                    let Some((question, route)) = token
                        .parse::<usize>()
                        .ok()
                        .and_then(|n| n.checked_sub(1))
                        .and_then(|n| panel.route_at(n))
                    else {
                        return Err(tr(
                            language,
                            "问询选择无效，编号超出范围。",
                            "Invalid inquiry selection: index out of range.",
                        ));
                    };
                    if !typed[question].contains(&route) {
                        typed[question].push(route);
                    }
                }
                for (index, routes) in typed
                    .into_iter()
                    .enumerate()
                    .filter(|(_, routes)| !routes.is_empty())
                {
                    if panel.questions[index].multiple {
                        for route in routes {
                            if !picks[index].contains(&route) {
                                picks[index].push(route);
                            }
                        }
                    } else if routes.len() == 1 {
                        picks[index] = routes;
                    } else {
                        return Err(tr(
                            language,
                            &format!("第 {} 题仅支持单选，请只提供一个编号。", index + 1),
                            &format!(
                                "Question {} is single-select; provide one index only.",
                                index + 1
                            ),
                        ));
                    }
                }
                note = "";
            }
        }
        if !submit_choices
            && picks.iter().all(Vec::is_empty)
            && !panel.answers.iter().any(|answer| answer.confirmed)
        {
            return Ok(None);
        }
        let mut lines = vec![tr(language, "[问询面板选择]", "[Inquiry Panel Selection]")];
        for (index, (question, picks)) in panel.questions.iter().zip(picks).enumerate() {
            lines.push(if panel.questions.len() > 1 {
                self.format_inquiry_question_label(index, panel.questions.len(), &question.question)
            } else {
                tr(
                    language,
                    &format!("问题：{}", question.question),
                    &format!("Question: {}", question.question),
                )
            });
            if picks.is_empty() {
                lines.push(tr(language, "- 无偏好", "- No preference"));
            }
            for route in picks.into_iter().map(|index| &question.routes[index]) {
                let line = match &route.description {
                    Some(description) if self.is_zh_language() => {
                        format!("- {}：{description}", route.label)
                    }
                    Some(description) => format!("- {}: {description}", route.label),
                    None => format!("- {}", route.label),
                };
                lines.push(line);
            }
        }
        if !note.trim().is_empty() {
            lines.push(String::new());
            lines.push(tr(
                language,
                &format!("用户补充：{note}"),
                &format!("Additional notes: {note}"),
            ));
        }
        Ok(Some(lines.join("\n")))
    }

    fn format_inquiry_question_label(
        &self,
        question_index: usize,
        question_total: usize,
        question: &str,
    ) -> String {
        if self.is_zh_language() {
            format!(
                "问题 {}/{}：{}",
                question_index + 1,
                question_total,
                question
            )
        } else {
            format!(
                "Question {}/{}: {}",
                question_index + 1,
                question_total,
                question
            )
        }
    }

    pub(super) fn parse_inquiry_panel_state(&self, payload: &Value) -> Option<InquiryPanelState> {
        let raw_items = match payload.get("questions").and_then(Value::as_array) {
            Some(items) => items.as_slice(),
            // 旧版扁平单题写法（含历史线程里的面板）。
            None => std::slice::from_ref(payload),
        };
        let questions = raw_items
            .iter()
            .filter_map(|item| self.parse_inquiry_question(item))
            .collect::<Vec<_>>();
        if questions.is_empty() {
            return None;
        }
        Some(InquiryPanelState::new(
            payload
                .get("turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            questions,
        ))
    }

    fn parse_inquiry_question(&self, payload: &Value) -> Option<InquiryQuestion> {
        let question = payload
            .get("question")
            .or_else(|| payload.get("prompt"))
            .or_else(|| payload.get("title"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let routes = payload
            .get("options")
            .or_else(|| payload.get("routes"))
            .or_else(|| payload.get("choices"))
            .and_then(Value::as_array)?;
        let mut normalized_routes = Vec::new();
        for item in routes {
            let (label, description, recommended) = match item {
                Value::String(value) => (value.trim().to_string(), None, false),
                Value::Object(map) => {
                    let label = map
                        .get("label")
                        .or_else(|| map.get("title"))
                        .or_else(|| map.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    let description = map
                        .get("description")
                        .or_else(|| map.get("detail"))
                        .or_else(|| map.get("desc"))
                        .or_else(|| map.get("summary"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(ToString::to_string);
                    let recommended = map
                        .get("recommended")
                        .or_else(|| map.get("preferred"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    (label, description, recommended)
                }
                _ => continue,
            };
            if label.is_empty() {
                continue;
            }
            normalized_routes.push(InquiryRoute {
                label,
                description,
                recommended,
            });
        }
        if normalized_routes.is_empty() {
            return None;
        }
        let question = if question.is_empty() {
            crate::locale::tr(
                self.display_language.as_str(),
                "请选择继续方式",
                "Choose a route to continue",
            )
        } else {
            question
        };
        let multiple = payload
            .get("multiple")
            .or_else(|| payload.get("allow_multiple"))
            .or_else(|| payload.get("multi"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Some(InquiryQuestion {
            question,
            routes: normalized_routes,
            multiple,
        })
    }

    pub(super) fn parse_inquiry_panel_from_tool_result(
        &self,
        payload: &Value,
    ) -> Option<InquiryPanelState> {
        self.parse_inquiry_panel_state(payload)
            .or_else(|| {
                payload
                    .get("result")
                    .and_then(|value| self.parse_inquiry_panel_state(value))
            })
            .or_else(|| {
                payload
                    .get("output")
                    .and_then(|value| self.parse_inquiry_panel_state(value))
            })
            .or_else(|| {
                payload
                    .get("data")
                    .and_then(|value| self.parse_inquiry_panel_state(value))
            })
            .map(|mut panel| {
                panel.inquiry_turn_id = panel.inquiry_turn_id.or_else(|| {
                    payload
                        .get("turn_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                });
                panel
            })
    }

    fn show_inquiry_panel_prompt(&mut self, panel: &InquiryPanelState) {
        let question_total = panel.questions.len();
        let mut global_index = 0usize;
        for (question_index, question) in panel.questions.iter().enumerate() {
            let header = if question_index == 0 && question_total == 1 {
                if self.is_zh_language() {
                    format!("[问询面板] {}", question.question)
                } else {
                    format!("[Inquiry Panel] {}", question.question)
                }
            } else {
                self.format_inquiry_question_label(
                    question_index,
                    question_total,
                    &question.question,
                )
            };
            self.push_log(LogKind::Inquiry, header);
            for route in &question.routes {
                let badge = if route.recommended {
                    if self.is_zh_language() {
                        "（推荐）"
                    } else {
                        " (recommended)"
                    }
                } else {
                    ""
                };
                let line = if let Some(description) = route.description.as_deref() {
                    if self.is_zh_language() {
                        format!(
                            "  {}. {}{}：{}",
                            global_index + 1,
                            route.label,
                            badge,
                            description
                        )
                    } else {
                        format!(
                            "  {}. {}{}: {}",
                            global_index + 1,
                            route.label,
                            badge,
                            description
                        )
                    }
                } else {
                    format!("  {}. {}{}", global_index + 1, route.label, badge)
                };
                self.push_log(LogKind::Inquiry, line);
                global_index += 1;
            }
        }
        self.push_log(LogKind::Inquiry, self.inquiry_key_hint());
    }
}

#[cfg(test)]
#[path = "inquiry_panel_tests.rs"]
mod tests;
