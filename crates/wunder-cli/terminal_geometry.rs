//! Terminal cell geometry: how tall one character cell is compared with its
//! width. The context map uses it to lay out its tiles without stretching
//! them; `terminal_cell_aspect` trusts the pixel fields of `TIOCGWINSZ` and
//! falls back to the platform's usual monospace ratio when the terminal does
//! not report them (Windows consoles always report zero).

#[cfg(windows)]
const DESKTOP_LAUNCH_ENV: &str = "WUNDER_DESKTOP_CLI";
#[cfg(windows)]
const DESKTOP_LAUNCH_COLUMNS: u16 = 80;

/// Cell aspect assumed when the terminal reports no usable pixel size.
///
/// A monospace cell is taller than it is wide, and by how much depends on the
/// font: DejaVu Sans Mono is 1.93, Ubuntu Mono 2.00, Noto Sans Mono 2.27, and
/// the Ubuntu/GNOME Terminal default (Ubuntu Sans Mono 13) is 2.10. Windows
/// consoles use 8×16 or 9×18 raster cells, i.e. exactly 2.0.
#[cfg(windows)]
pub(crate) const FALLBACK_CELL_ASPECT: f32 = 2.0;
#[cfg(not(windows))]
pub(crate) const FALLBACK_CELL_ASPECT: f32 = 2.1;
/// Plausibility window for a cell aspect. Terminals that report a stale pixel
/// size (or a size from before a font change) fall back instead.
pub(crate) const CELL_ASPECT_RANGE: std::ops::RangeInclusive<f32> = 1.2..=4.0;

/// Cell shape of the multiplexer's own default (`tmux`), which it reports for
/// any client that does not tell it the real pixel size.
const FABRICATED_CELL_WIDTH: u32 = 16;
const FABRICATED_CELL_HEIGHT: u32 = 32;

/// Whether a terminal multiplexer sits between this process and the real
/// terminal. Their cell reports are the *client's* geometry as the multiplexer
/// remembers it, which for a client that reports no pixels is a hard-coded
/// default.
pub(crate) fn behind_multiplexer() -> bool {
    ["TMUX", "STY", "ZELLIJ"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
        || std::env::var("TERM").is_ok_and(|term| {
            term.starts_with("tmux") || term.starts_with("screen") || term.starts_with("zellij")
        })
}

/// A report that is exactly the multiplexer's own default cell. A real font
/// with the same 16×32 raster exists, but it would not be reported *through* a
/// multiplexer, so this is unambiguous there.
#[cfg_attr(not(test), allow(dead_code))]
fn is_fabricated_cell(columns: u16, rows: u16, width_px: u16, height_px: u16) -> bool {
    u32::from(width_px) == u32::from(columns) * FABRICATED_CELL_WIDTH
        && u32::from(height_px) == u32::from(rows) * FABRICATED_CELL_HEIGHT
}

#[cfg(not(windows))]
pub(crate) fn terminal_cell_aspect() -> Option<f32> {
    let size = crossterm::terminal::window_size().ok()?;
    // Inside a multiplexer a report that is exactly the multiplexer's default
    // cell is not a measurement of this font; treat it as "unknown".
    if behind_multiplexer() && is_fabricated_cell(size.columns, size.rows, size.width, size.height)
    {
        return None;
    }
    measured_cell_aspect(size.columns, size.rows, size.width, size.height)
}

/// Windows consoles answer `ws_xpixel`/`ws_ypixel` with zero, so the fallback
/// is the rule there rather than a measurement.
#[cfg(windows)]
pub(crate) fn terminal_cell_aspect() -> Option<f32> {
    None
}

#[cfg(windows)]
pub(crate) fn configure_desktop_launch_window() {
    use crossterm::terminal::SetSize;
    use std::io::{self, IsTerminal};

    if std::env::var_os(DESKTOP_LAUNCH_ENV).is_none() {
        return;
    }
    let mut stdout = io::stdout();
    if !stdout.is_terminal() {
        return;
    }
    let _ = crossterm::execute!(
        stdout,
        SetSize(
            DESKTOP_LAUNCH_COLUMNS,
            desktop_launch_rows(DESKTOP_LAUNCH_COLUMNS)
        )
    );
}

#[cfg(windows)]
fn desktop_launch_rows(columns: u16) -> u16 {
    (f32::from(columns) / FALLBACK_CELL_ASPECT).round() as u16
}

#[cfg(not(windows))]
pub(crate) fn configure_desktop_launch_window() {}

/// Cell aspect from a window size, `None` when the numbers cannot be trusted.
/// VTE-based terminals (GNOME Terminal, Tilix) report zeroes here, which is
/// why the fallback matters as much as the measurement.
/// Windows consoles never reach this path, only the tests do.
#[cfg_attr(all(windows, not(test)), allow(dead_code))]
fn measured_cell_aspect(columns: u16, rows: u16, width_px: u16, height_px: u16) -> Option<f32> {
    if columns == 0 || rows == 0 || width_px == 0 || height_px == 0 {
        return None;
    }
    let cell_width = f32::from(width_px) / f32::from(columns);
    let cell_height = f32::from(height_px) / f32::from(rows);
    let aspect = cell_height / cell_width;
    CELL_ASPECT_RANGE.contains(&aspect).then_some(aspect)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn desktop_launch_window_matches_console_cell_aspect() {
        assert_eq!(desktop_launch_rows(DESKTOP_LAUNCH_COLUMNS), 40);
        assert_eq!(desktop_launch_rows(60), 30);
    }

    #[test]
    fn the_cell_aspect_comes_from_the_reported_pixel_size() {
        // 80×24 cells in 800×480 pixels: 10 px wide, 20 px tall.
        assert_eq!(measured_cell_aspect(80, 24, 800, 480), Some(2.0));
        // A terminal that reports nothing, or a stale size, is not trusted.
        assert_eq!(measured_cell_aspect(80, 24, 0, 0), None);
        assert_eq!(measured_cell_aspect(0, 24, 800, 480), None);
        assert_eq!(measured_cell_aspect(80, 24, 800, 40), None);
        assert_eq!(measured_cell_aspect(80, 24, 800, 9600), None);
    }

    /// tmux reports a hard-coded 16×32 cell for any client that never told it
    /// the real pixel size, both through `TIOCGWINSZ` and through the escape
    /// query. That report is filtered out instead of stretching the map.
    #[test]
    fn the_multiplexer_default_cell_is_recognised_as_no_measurement() {
        assert!(is_fabricated_cell(80, 24, 1280, 768));
        assert!(is_fabricated_cell(110, 40, 1760, 1280));
        // Anything else is a real report and stays a measurement.
        assert!(!is_fabricated_cell(80, 24, 800, 624));
        assert!(!is_fabricated_cell(80, 24, 1280, 624));
        assert!(!is_fabricated_cell(80, 24, 800, 768));
    }
}
