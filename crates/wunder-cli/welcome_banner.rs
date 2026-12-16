//! The text banner a fresh CLI thread opens with: product name, version and
//! working directory. The transcript paints it at whatever width it has, so a
//! resize keeps the ordinary CLI left margin.

use ratatui::text::Line;

#[derive(Debug, Clone)]
pub(crate) struct Banner {
    version: String,
    workdir: String,
    is_zh: bool,
}

impl Banner {
    pub(crate) fn new(version: &str, workdir: &str, is_zh: bool) -> Self {
        Self {
            version: version.to_string(),
            workdir: workdir.to_string(),
            is_zh,
        }
    }

    pub(crate) fn lines(&self) -> Vec<Line<'static>> {
        crate::session_header::header_lines(
            self.version.as_str(),
            self.workdir.as_str(),
            self.is_zh,
        )
    }
}
