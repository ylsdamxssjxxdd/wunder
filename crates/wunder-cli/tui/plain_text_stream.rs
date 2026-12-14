use ratatui::text::Line;

use super::line_utils::line_to_static;
use super::wrapping::{word_wrap_line, RtOptions};

#[derive(Debug)]
pub(crate) struct PlainTextStreamCollector {
    stable_lines: Vec<Line<'static>>,
    emitted_lines: usize,
    current_line: String,
    width: usize,
}

impl PlainTextStreamCollector {
    pub(crate) fn new(width: usize) -> Self {
        Self {
            stable_lines: Vec::new(),
            emitted_lines: 0,
            current_line: String::new(),
            width: width.max(1),
        }
    }

    pub(crate) fn push_delta(&mut self, delta: &str) {
        for segment in delta.split_inclusive('\n') {
            let complete = segment.ends_with('\n');
            let text = segment.trim_end_matches(['\r', '\n']);
            self.current_line.push_str(text);
            if complete {
                self.stable_lines
                    .extend(wrap_line(&self.current_line, self.width));
                self.current_line.clear();
            }
        }
    }

    pub(crate) fn pending_preview(&self) -> Vec<Line<'static>> {
        if self.current_line.is_empty() {
            Vec::new()
        } else {
            wrap_line(&self.current_line, self.width)
        }
    }

    pub(crate) fn commit_complete_lines(&mut self) -> Vec<Line<'static>> {
        if self.emitted_lines >= self.stable_lines.len() {
            return Vec::new();
        }
        let lines = self.stable_lines[self.emitted_lines..].to_vec();
        self.emitted_lines = self.stable_lines.len();
        lines
    }
}

fn wrap_line(text: &str, width: usize) -> Vec<Line<'static>> {
    let source = Line::from(text.to_string());
    let wrapped = word_wrap_line(&source, RtOptions::new(width));
    if wrapped.is_empty() {
        vec![Line::default()]
    } else {
        wrapped.iter().map(line_to_static).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deltas_only_rewrap_the_open_text_line() {
        let mut collector = PlainTextStreamCollector::new(8);
        collector.push_delta("**bo");
        assert_eq!(collector.pending_preview()[0].to_string(), "**bo");
        collector.push_delta("ld** tail\nnext");
        assert_eq!(
            collector
                .commit_complete_lines()
                .iter()
                .map(Line::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
            "**bold**\ntail"
        );
        assert_eq!(collector.pending_preview()[0].to_string(), "next");
    }

    #[test]
    fn markdown_markers_stay_literal_until_the_final_render() {
        let mut collector = PlainTextStreamCollector::new(40);
        collector.push_delta("# Heading\n**bold** `code`");
        assert_eq!(
            collector.commit_complete_lines()[0].to_string(),
            "# Heading"
        );
        assert_eq!(
            collector.pending_preview()[0].to_string(),
            "**bold** `code`"
        );
    }
}
