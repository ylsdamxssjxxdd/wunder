//! Context-window presentation data and treemap layout shared by both native shells.

use crate::native::{NativeCompaction, NativeContextWindow};

/// The sixth palette slot: the checkpoint that replaced the thread's history.
/// It is not a conversation role; it is shown as its own band so the user can
/// see that old turns were folded into a summary instead of silently vanishing.
pub const COMPACTION_SLOT: i32 = 6;
pub const COMPACTION_KIND: &str = "compaction";

/// Parts in the order the card lists them; the index is the palette slot the
/// .slint side colours by. Compaction is appended last so the original five
/// keep their slots and colours.
const PART_SLOTS: [(&str, i32); 6] = [
    ("system", 1),
    ("tools", 2),
    ("files", 3),
    ("results", 4),
    ("chat", 5),
    (COMPACTION_KIND, COMPACTION_SLOT),
];

/// Below these sizes a tile cannot carry its text any more (magpie's rules).
const TILE_BARE_W: f64 = 54.0;
const TILE_BARE_H: f64 = 30.0;
const TILE_LOW_H: f64 = 46.0;
/// A tile is never laid smaller than this area, or thinner than this side.
const TILE_FLOOR: f64 = 700.0;
const TILE_SIDE: f64 = 16.0;
const TILE_MIN: f64 = 1500.0;
/// The used band never goes below this many pixels along the long side; only
/// an almost empty window reaches the floor, normal fills stay proportional.
const MIN_USED_LEN: f64 = 36.0;
const TILE_MAX_ITEMS: usize = 12;
const TIP_ROWS: usize = 5;

#[derive(Clone, Debug, Default)]
pub struct ItemRecord {
    pub tag: String,
    pub name: String,
    pub count: i64,
    pub tokens: i64,
}

#[derive(Clone, Debug, Default)]
pub struct PartRecord {
    pub slot: i32,
    pub tokens: i64,
    pub items: Vec<ItemRecord>,
}

#[derive(Clone, Debug, Default)]
pub struct Record {
    pub model: String,
    pub provider: String,
    pub window: i64,
    pub tokens: i64,
    pub measured: bool,
    pub turns: i64,
    pub parts: Vec<PartRecord>,
    /// The compaction behind this request, when the user may be told about it.
    /// `None` means the request was never compacted: the card draws no block
    /// and keeps its full height for the map.
    pub compaction: Option<CompactionBlock>,
}

/// What the card may honestly say about the compaction behind this request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompactionMode {
    /// A confirmed compaction of this request that carried a summary body.
    #[default]
    Summary,
    /// A confirmed compaction that carried only continuation/resume rows: the
    /// old turns were dropped, but no summary text exists to open.
    Continuation,
    /// The thread was compacted, but this recorded request predates it. The
    /// card may report the thread state, never a summary link.
    Thread,
}

impl CompactionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Continuation => "continuation",
            Self::Thread => "thread",
        }
    }
}

/// The compaction block drawn above the map. Its fields are only what the
/// shells show: the source range, the token movement, and an excerpt. Nothing
/// here sizes a rectangle, so a small checkpoint never pretends to be a large
/// share of the window.
#[derive(Clone, Debug, Default)]
pub struct CompactionBlock {
    pub mode: CompactionMode,
    /// Tokens the replaced history held; 0 when the record does not know.
    pub before: i64,
    /// The engine's estimate of what the summary itself takes; 0 unknown.
    pub after: i64,
    /// Rows the compaction replaced, -1 when the record does not know.
    pub users: i64,
    pub assistants: i64,
    pub tools: i64,
    /// First characters of the summary, whitespace-collapsed. Empty when the
    /// record has no summary or the text is no longer in memory.
    pub preview: String,
    /// One or two short excerpts of the human tasks the summary was built from.
    /// Empty when the record does not know: the card then falls back to the
    /// row counts, and to nothing at all if those are unknown too.
    pub source_preview: String,
    /// The compaction part's own tokens in this request (0 unknown): only the
    /// small share swatch uses it, never the block's height.
    pub part_tokens: i64,
    /// The request's used tokens, the swatch's denominator.
    pub used: i64,
    /// True when the preview came from the request snapshot (a record written
    /// before the display record existed); the full text then lives in that
    /// item, not in the store.
    pub from_snapshot: bool,
    /// True when a click can open a real summary body. A thread-level or
    /// continuation-only block must never look like a link.
    pub openable: bool,
}

/// Longest excerpt the card shows before the full text is opened.
pub const SUMMARY_PREVIEW_CHARS: usize = 220;
/// The source line is one line on any width: it names the work, it is not read
/// as a paragraph.
pub const SOURCE_PREVIEW_CHARS: usize = 72;
/// Calls listed at once in a row's detail. A row that made more keeps the rest
/// behind one "N more" line: the list is paged, never silently truncated.
pub const CALLS_PAGE: usize = 20;

/// How many of `total` calls the list shows once `pages` pages are loaded, and
/// how many are still hidden behind the "more" line. `pages` is 1-based; any
/// value below 1 counts as the first page.
pub fn call_window(total: usize, pages: usize) -> (usize, usize) {
    let shown = total.min(CALLS_PAGE.saturating_mul(pages.max(1)));
    (shown, total - shown)
}

#[derive(Clone, Debug, Default)]
pub struct Tip {
    pub kind: String,
    pub slot: i32,
    pub tag: String,
    pub name: String,
    pub count: i64,
    pub value: String,
    pub pct: String,
    pub rows: Vec<TipRow>,
    pub more: i32,
}

#[derive(Clone, Debug, Default)]
pub struct TipRow {
    pub tag: String,
    pub name: String,
    pub count: i64,
    pub value: String,
}

impl Record {
    pub fn from_native(native: NativeContextWindow) -> Self {
        Self::from_native_with(native, false)
    }

    /// `thread_compacted` is the composer's own flag: when the request was
    /// recorded before a manual compaction there is no checkpoint to describe,
    /// and the card may only say that much.
    pub fn from_native_with(native: NativeContextWindow, thread_compacted: bool) -> Self {
        let mut native_parts = native.parts;
        let mut parts = Vec::new();
        // The summary row's text lives in process memory only, so take it while
        // the snapshot is still here: a record written before the display
        // record existed can still show its excerpt.
        let mut snapshot_summary: Option<String> = None;
        for (kind, slot) in PART_SLOTS {
            let Some(index) = native_parts.iter().position(|part| part.kind == kind) else {
                continue;
            };
            let part = native_parts.swap_remove(index);
            if kind == COMPACTION_KIND {
                snapshot_summary = part
                    .items
                    .iter()
                    .find(|item| {
                        item.tag == "summary" && item.tokens > 0 && !item.text.trim().is_empty()
                    })
                    .map(|item| item.text.clone());
            }
            parts.push(PartRecord {
                slot,
                tokens: part.tokens,
                items: part
                    .items
                    .into_iter()
                    .map(|item| ItemRecord {
                        tag: item.tag,
                        name: item.name,
                        count: item.count,
                        tokens: item.tokens,
                    })
                    .collect(),
            });
        }
        let tokens: i64 = parts.iter().map(|part| part.tokens).sum();
        let part_tokens = parts
            .iter()
            .find(|part| part.slot == COMPACTION_SLOT)
            .map(|part| part.tokens)
            .unwrap_or(0);
        let compaction = compaction_block(
            native.compaction,
            part_tokens,
            snapshot_summary,
            thread_compacted,
            tokens,
        );
        Self {
            model: native.model,
            provider: native.provider,
            window: native.window,
            tokens,
            measured: native.measured,
            turns: native.turns,
            parts,
            compaction,
        }
    }

    pub fn has_data(&self) -> bool {
        !self.parts.is_empty() && self.tokens > 0
    }

    pub fn part(&self, slot: i32) -> Option<&PartRecord> {
        self.parts.iter().find(|part| part.slot == slot)
    }

    /// The compaction checkpoint part, when this request carried one.
    pub fn compaction(&self) -> Option<&PartRecord> {
        self.part(COMPACTION_SLOT).filter(|part| part.tokens > 0)
    }

    /// The genuine summary text item, if the checkpoint has one. A compaction
    /// that only carries continuation/assistant-resume rows has no summary to
    /// open, and the shells must not call it one.
    pub fn compaction_summary(&self) -> Option<&ItemRecord> {
        self.compaction()?
            .items
            .iter()
            .find(|item| item.tag == "summary" && item.tokens > 0)
    }

    /// The model this request went to, "provider › model" like the reference.
    pub fn model_label(&self) -> String {
        let provider = self.provider.trim();
        let model = self.model.trim();
        match (provider.is_empty(), model.is_empty()) {
            (true, _) => model.to_string(),
            (false, true) => provider.to_string(),
            (false, false) => format!("{provider} › {model}"),
        }
    }
}

/// Assemble the block the card draws above the map. The display record is the
/// authority; a request recorded before it existed still describes its own
/// checkpoint as part six, and the composer's thread flag covers a manual
/// compaction that no request has carried yet. Anything else is `None`, so an
/// uncompacted thread never spends map height on an empty band.
fn compaction_block(
    display: Option<NativeCompaction>,
    part_tokens: i64,
    snapshot_summary: Option<String>,
    thread_compacted: bool,
    used: i64,
) -> Option<CompactionBlock> {
    if let Some(display) = display {
        // A record with nothing in it describes no checkpoint; do not turn an
        // empty row into a block that says "compacted".
        let known = display.before_tokens > 0
            || display.after_estimate_tokens > 0
            || display.source_users >= 0
            || display.source_assistants >= 0
            || display.source_tools >= 0
            || !display.source_preview.trim().is_empty()
            || !display.summary_preview.trim().is_empty()
            || display.has_summary;
        if known {
            return Some(CompactionBlock {
                mode: if display.has_summary {
                    CompactionMode::Summary
                } else {
                    CompactionMode::Continuation
                },
                before: display.before_tokens.max(0),
                after: display.after_estimate_tokens.max(0),
                users: display.source_users,
                assistants: display.source_assistants,
                tools: display.source_tools,
                preview: if display.has_summary {
                    preview_text(&display.summary_preview, SUMMARY_PREVIEW_CHARS)
                } else {
                    // No summary was committed: an excerpt here would describe
                    // text the model never received.
                    String::new()
                },
                source_preview: preview_text(&display.source_preview, SOURCE_PREVIEW_CHARS),
                part_tokens,
                used,
                from_snapshot: false,
                // A confirmed summary is readable through the summary endpoint
                // even when the excerpt itself is empty.
                openable: display.has_summary,
            });
        }
    }
    if part_tokens > 0 {
        let preview = snapshot_summary
            .as_deref()
            .map(|text| preview_text(text, SUMMARY_PREVIEW_CHARS))
            .unwrap_or_default();
        let has_summary = snapshot_summary.is_some();
        return Some(CompactionBlock {
            mode: if has_summary {
                CompactionMode::Summary
            } else {
                CompactionMode::Continuation
            },
            // The old snapshot never recorded what the replaced history held,
            // so the card must not invent a before/after pair for it.
            before: 0,
            after: 0,
            users: -1,
            assistants: -1,
            tools: -1,
            openable: !preview.is_empty(),
            preview,
            source_preview: String::new(),
            part_tokens,
            used,
            from_snapshot: true,
        });
    }
    if thread_compacted {
        return Some(CompactionBlock {
            mode: CompactionMode::Thread,
            before: 0,
            after: 0,
            users: -1,
            assistants: -1,
            tools: -1,
            preview: String::new(),
            source_preview: String::new(),
            part_tokens: 0,
            used,
            from_snapshot: false,
            openable: false,
        });
    }
    None
}

/// Collapse whitespace into single spaces and cut at a character boundary, so
/// an excerpt reads as one plain line. Leading Markdown headings are dropped:
/// a summary that opens with "## 摘要" would otherwise spend its excerpt on the
/// title the card already shows. The full text is never shortened here — it is
/// fetched on demand when the user opens it.
pub fn preview_text(text: &str, max_chars: usize) -> String {
    let body = text
        .lines()
        .skip_while(|line| {
            let trimmed = line.trim();
            trimmed.is_empty() || trimmed.starts_with('#')
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::with_capacity(max_chars.min(body.len()) + 4);
    let mut pending_space = false;
    let mut count = 0usize;
    for ch in body.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    out.trim_end().to_string()
}

/// Everything both shells paint for the compaction band, already in the shape
/// the shared Slint component takes. Wording stays in the UI (the two languages
/// live there); this only decides what is known and formats the numbers.
#[derive(Clone, Debug, Default)]
pub struct CompactionView {
    pub visible: bool,
    /// `summary` / `continuation` / `thread`.
    pub mode: &'static str,
    pub source_preview: String,
    pub preview: String,
    /// "48.2K" / "6.4K"; empty when the record does not know.
    pub before_text: String,
    pub after_text: String,
    pub users: i32,
    pub assistants: i32,
    pub tools: i32,
    /// The checkpoint's own share of the request, for the small swatch.
    pub share: f32,
    pub openable: bool,
}

impl CompactionView {
    /// The record's own view. `visible` says a compaction is worth telling the
    /// user about at all; the card either draws it as the ordinary sixth part
    /// tile (when the request has parts) or only offers the empty-state link.
    pub fn of(record: &Record) -> Self {
        let Some(block) = record.compaction.as_ref() else {
            return Self::default();
        };
        Self {
            visible: true,
            mode: block.mode.as_str(),
            source_preview: block.source_preview.clone(),
            preview: block.preview.clone(),
            before_text: if block.before > 0 {
                fmt_k(block.before)
            } else {
                String::new()
            },
            after_text: if block.after > 0 {
                fmt_k(block.after)
            } else {
                String::new()
            },
            users: block.users.clamp(-1, i32::MAX as i64) as i32,
            assistants: block.assistants.clamp(-1, i32::MAX as i64) as i32,
            tools: block.tools.clamp(-1, i32::MAX as i64) as i32,
            share: if block.used > 0 && block.part_tokens > 0 {
                (block.part_tokens as f32 / block.used as f32).clamp(0.0, 1.0)
            } else {
                0.0
            },
            openable: block.openable,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TileKind {
    Part,
    Item,
    More,
    Free,
}

impl TileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Part => "part",
            Self::Item => "item",
            Self::More => "more",
            Self::Free => "free",
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    value: f64,
    // Tokens the tile reports (an item's own, a part's, a free remainder).
    tokens: i64,
    kind: TileKind,
    slot: i32,
    tag: String,
    name: String,
    count: i64,
    // Index among the part's sorted items; -1 for a part, -2 for gathered
    // small items, -3 for free space.
    item: i32,
    // Sorted item indices this tile stands for, for its hover card.
    its: Vec<usize>,
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub tiles: Vec<Tile>,
    pub tips: Vec<Tip>,
}

#[derive(Clone, Debug)]
pub struct Tile {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub slot: i32,
    pub kind: TileKind,
    pub tag: String,
    pub name: String,
    pub count: i64,
    pub tokens: i64,
    pub item: i32,
    pub show_name: bool,
    pub show_value: bool,
    /// The compaction block's own excerpt, when this tile is that block and is
    /// big enough to hold it. Empty everywhere else.
    pub note: String,
}

impl Tile {
    pub fn display_value(&self, record: &Record) -> String {
        let value = fmt_k(self.tokens);
        if self.kind == TileKind::Free {
            return format!("{value} · {}", pct(self.tokens, record.window));
        }
        value
    }
}

/// Squarified treemap (Bruls, Huizing, van Wijk), in the order given: a strip
/// is kept while adding to it lowers the worst aspect ratio, then laid along
/// the rectangle's short side.
fn squarify(entries: &[Entry], rect: Rect) -> Vec<(Rect, usize)> {
    let mut out = Vec::new();
    let live: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.value > 0.0)
        .map(|(index, _)| index)
        .collect();
    let total: f64 = live.iter().map(|index| entries[*index].value).sum();
    if total <= 0.0 || rect.w <= 0.0 || rect.h <= 0.0 {
        return out;
    }
    let k = rect.w * rect.h / total;
    let worst = |row: &[usize], side: f64| -> f64 {
        let mut sum = 0.0;
        let mut hi: f64 = 0.0;
        let mut lo = f64::INFINITY;
        for index in row {
            let scaled = entries[*index].value * k;
            sum += scaled;
            hi = hi.max(scaled);
            lo = lo.min(scaled);
        }
        if sum <= 0.0 || lo <= 0.0 {
            return f64::INFINITY;
        }
        ((side * side * hi) / (sum * sum)).max((sum * sum) / (side * side * lo))
    };
    let mut rect = rect;
    let mut row: Vec<usize> = Vec::new();
    for index in live {
        let side = rect.w.min(rect.h);
        if row.is_empty() {
            row.push(index);
            continue;
        }
        let mut candidate = row.clone();
        candidate.push(index);
        if worst(&candidate, side) <= worst(&row, side) {
            row = candidate;
            continue;
        }
        out.extend(lay_row(entries, &row, k, &mut rect));
        row = vec![index];
    }
    if !row.is_empty() {
        out.extend(lay_row(entries, &row, k, &mut rect));
    }
    out
}

fn lay_row(entries: &[Entry], row: &[usize], k: f64, rect: &mut Rect) -> Vec<(Rect, usize)> {
    let sum: f64 = row.iter().map(|index| entries[*index].value * k).sum();
    let mut out = Vec::with_capacity(row.len());
    if rect.w >= rect.h {
        let cw = sum / rect.h;
        let mut cy = rect.y;
        for index in row {
            let ch = entries[*index].value * k / cw;
            out.push((
                Rect {
                    x: rect.x,
                    y: cy,
                    w: cw,
                    h: ch,
                },
                *index,
            ));
            cy += ch;
        }
        rect.x += cw;
        rect.w -= cw;
    } else {
        let rh = sum / rect.w;
        let mut cx = rect.x;
        for index in row {
            let cw = entries[*index].value * k / rh;
            out.push((
                Rect {
                    x: cx,
                    y: rect.y,
                    w: cw,
                    h: rh,
                },
                *index,
            ));
            cx += cw;
        }
        rect.y += rh;
        rect.h -= rh;
    }
    out
}

/// Raise every value to at least the area share of `floor_px`, so a part with
/// a handful of tokens still owns a tile one can point at.
fn floor_areas(entries: &mut [Entry], area: f64, floor_px: f64) {
    let sum: f64 = entries.iter().map(|entry| entry.value).sum();
    if sum <= 0.0 || area <= 0.0 {
        return;
    }
    let lo = sum * floor_px / area;
    for entry in entries {
        entry.value = entry.value.max(lo);
    }
}

fn sorted_items(part: &PartRecord) -> Vec<&ItemRecord> {
    let mut items: Vec<&ItemRecord> = part.items.iter().filter(|item| item.tokens > 0).collect();
    items.sort_by(|a, b| b.tokens.cmp(&a.tokens));
    items
}

/// Items as the request carried them: system prompt and reminders, tools,
/// images, tool results, then the turns in conversation order. The map and
/// grid still sort by size; the contents list does not.
pub fn listed_items(part: &PartRecord) -> Vec<&ItemRecord> {
    part.items.iter().filter(|item| item.tokens > 0).collect()
}

pub fn layout(record: &Record, width: f64, height: f64, include_tips: bool) -> Layout {
    let mut laid = Layout::default();
    if !record.has_data()
        || !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
    {
        return laid;
    }
    let (w, h) = (width, height);
    let scale = record.window.max(record.tokens).max(1) as f64;
    let used = record.tokens as f64;
    let long = w.max(h);
    let across = w >= h;
    // The used band keeps its exact share of the long side, so the free block
    // covers exactly the window's remaining share. Only a nearly empty window
    // (below MIN_USED_LEN of the long side) gets that floor, just enough for
    // its parts to stay visible; every normal fill stays proportional.
    let used_len = if used < scale {
        (long * (used / scale)).clamp(MIN_USED_LEN.min(long), long)
    } else {
        long
    };
    let (band, free_rect) = if across {
        (
            Rect {
                x: 0.0,
                y: 0.0,
                w: used_len,
                h,
            },
            Rect {
                x: used_len,
                y: 0.0,
                w: w - used_len,
                h,
            },
        )
    } else {
        (
            Rect {
                x: 0.0,
                y: 0.0,
                w,
                h: used_len,
            },
            Rect {
                x: 0.0,
                y: used_len,
                w,
                h: h - used_len,
            },
        )
    };

    let parts: Vec<_> = record.parts.iter().filter(|part| part.tokens > 0).collect();
    let mut part_entries: Vec<Entry> = parts
        .iter()
        .map(|part| Entry {
            value: part.tokens as f64,
            tokens: part.tokens,
            kind: TileKind::Part,
            slot: part.slot,
            tag: String::new(),
            name: String::new(),
            count: 0,
            item: -1,
            its: Vec::new(),
        })
        .collect();
    floor_areas(&mut part_entries, band.w * band.h, TILE_FLOOR);
    let mut part_rects = squarify(&part_entries, band);
    // A part between large ones would be a strip too thin to point at: raise
    // its value until it is at least TILE_SIDE across both ways.
    for _ in 0..8 {
        let thin: Vec<usize> = part_rects
            .iter()
            .filter(|(rect, _)| rect.w.min(rect.h) < TILE_SIDE)
            .map(|(_, index)| *index)
            .collect();
        if thin.is_empty() {
            break;
        }
        for index in thin {
            let rect = part_rects
                .iter()
                .find(|(_, at)| *at == index)
                .map(|(rect, _)| *rect)
                .unwrap_or(Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 1.0,
                    h: 1.0,
                });
            let side = rect.w.min(rect.h).max(1.0);
            part_entries[index].value *= (TILE_SIDE / side) * 1.05;
        }
        part_rects = squarify(&part_entries, band);
    }

    for (rect, index) in part_rects {
        let Some(part) = parts.get(index) else {
            continue;
        };
        let entry = &part_entries[index];
        let sorted = sorted_items(part);
        // The compaction checkpoint stays one real part block: its rows are
        // the summary and the continuation the engine wrote, not sub-areas a
        // person can size by clicking. The block says what it left behind when
        // it is big enough to hold a line, and keeps the plain name+value when
        // it is small.
        let note = if part.slot == COMPACTION_SLOT && rect.w >= 150.0 && rect.h >= 86.0 {
            record
                .compaction
                .as_ref()
                .map(|block| block.preview.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        emit_tile(
            &mut laid,
            rect,
            entry,
            &sorted,
            record.tokens,
            record.window.max(record.tokens),
            w,
            h,
            include_tips,
            &note,
        );
        if part.slot == COMPACTION_SLOT || sorted.is_empty() {
            continue;
        }
        let area = rect.w * rect.h;
        if area < TILE_MIN * 2.0 {
            continue;
        }
        let isum: f64 = sorted.iter().map(|item| item.tokens as f64).sum();
        let mut kept: Vec<Entry> = Vec::new();
        let mut rest: Vec<usize> = Vec::new();
        for (rank, item) in sorted.iter().enumerate() {
            if kept.len() < TILE_MAX_ITEMS && (item.tokens as f64 / isum) * area >= TILE_MIN {
                kept.push(Entry {
                    value: item.tokens as f64,
                    tokens: item.tokens,
                    kind: TileKind::Item,
                    slot: part.slot,
                    tag: item.tag.clone(),
                    name: item.name.clone(),
                    count: item.count,
                    item: rank as i32,
                    its: vec![rank],
                });
            } else {
                rest.push(rank);
            }
        }
        if !rest.is_empty() {
            // One leftover item stays its own tile; several become "more".
            if rest.len() == 1 {
                let rank = rest[0];
                let item = sorted[rank];
                kept.push(Entry {
                    value: item.tokens as f64,
                    tokens: item.tokens,
                    kind: TileKind::Item,
                    slot: part.slot,
                    tag: item.tag.clone(),
                    name: item.name.clone(),
                    count: item.count,
                    item: rank as i32,
                    its: vec![rank],
                });
            } else {
                let tokens: i64 = rest.iter().map(|rank| sorted[*rank].tokens).sum();
                kept.push(Entry {
                    value: tokens as f64,
                    tokens,
                    kind: TileKind::More,
                    slot: part.slot,
                    tag: String::new(),
                    name: String::new(),
                    count: rest.len() as i64,
                    item: -2,
                    its: rest,
                });
            }
        }
        // A long tail of small results can outweigh every named row put
        // together: cap the aggregate at the named rows' own weight, so it
        // never swallows the part. Its true tokens still ride on the tile and
        // in the tip; only the rectangle share is bounded.
        if kept.len() > 1 {
            let others: f64 = kept
                .iter()
                .filter(|entry| entry.kind != TileKind::More)
                .map(|entry| entry.value)
                .sum();
            for entry in kept.iter_mut().filter(|entry| entry.kind == TileKind::More) {
                entry.value = entry.value.min(others);
            }
        }
        floor_areas(&mut kept, area, TILE_FLOOR);
        let mut laid_items = squarify(&kept, rect);
        // A trailing row can still land as a sliver (one tiny turn after a
        // dominant one). Raise that row until it is pointable instead of
        // throwing the whole breakdown away and leaving one giant block.
        for _ in 0..8 {
            let thin: Vec<usize> = laid_items
                .iter()
                .filter(|(rect, _)| rect.w.min(rect.h) < TILE_SIDE)
                .map(|(_, index)| *index)
                .collect();
            if thin.is_empty() {
                break;
            }
            for index in thin {
                if kept[index].kind == TileKind::More {
                    continue;
                }
                let side = laid_items
                    .iter()
                    .find(|(_, at)| *at == index)
                    .map(|(rect, _)| rect.w.min(rect.h))
                    .unwrap_or(1.0)
                    .max(1.0);
                kept[index].value *= (TILE_SIDE / side) * 1.05;
            }
            laid_items = squarify(&kept, rect);
        }
        // The part tile is replaced by its items.
        if !laid_items.is_empty() {
            laid.tiles.pop();
            laid.tips.pop();
        }
        for (item_rect, item_index) in laid_items {
            let item_entry = &kept[item_index];
            emit_tile(
                &mut laid,
                item_rect,
                item_entry,
                &sorted,
                record.tokens,
                record.window.max(record.tokens),
                w,
                h,
                include_tips,
                "",
            );
        }
    }

    if free_rect.w > 0.0 && free_rect.h > 0.0 {
        let free = (record.window.max(record.tokens) as i64 - record.tokens).max(0);
        let entry = Entry {
            value: free as f64,
            tokens: free,
            kind: TileKind::Free,
            slot: 0,
            tag: String::new(),
            name: String::new(),
            count: 0,
            item: -3,
            its: Vec::new(),
        };
        emit_tile(
            &mut laid,
            free_rect,
            &entry,
            &[],
            record.tokens,
            record.window.max(record.tokens),
            w,
            h,
            include_tips,
            "",
        );
    }
    laid
}

fn emit_tile(
    laid: &mut Layout,
    rect: Rect,
    entry: &Entry,
    sorted: &[&ItemRecord],
    prompt_tokens: i64,
    scale_tokens: i64,
    map_w: f64,
    map_h: f64,
    include_tips: bool,
    note: &str,
) {
    // 安全盒保护：squarify 的浮点累加与局部提薄循环都可能让一块稍微探出
    // 地图盒。把瓦片裁进 [0, map_w] × [0, map_h]，换算成比例后保证
    // x+w ≤ 1.0、y+h ≤ 1.0，任何卡高下最后一行都不会被边缘切掉。
    let mut rect = rect;
    rect.x = rect.x.clamp(0.0, map_w);
    rect.y = rect.y.clamp(0.0, map_h);
    rect.w = rect.w.max(0.0).min(map_w - rect.x);
    rect.h = rect.h.max(0.0).min(map_h - rect.y);
    let bare = rect.w < TILE_BARE_W || rect.h < TILE_BARE_H;
    let low = rect.h < TILE_LOW_H;
    laid.tiles.push(Tile {
        x: (rect.x / map_w) as f32,
        y: (rect.y / map_h) as f32,
        w: (rect.w / map_w) as f32,
        h: (rect.h / map_h) as f32,
        slot: entry.slot,
        kind: entry.kind,
        tag: entry.tag.clone(),
        name: entry.name.clone(),
        count: entry.count,
        tokens: entry.tokens,
        item: entry.item,
        show_name: !bare,
        show_value: !bare && !low,
        note: note.to_string(),
    });
    if include_tips {
        laid.tips
            .push(tip_of(entry, sorted, prompt_tokens, scale_tokens));
    }
}

fn tip_of(entry: &Entry, sorted: &[&ItemRecord], prompt_tokens: i64, scale_tokens: i64) -> Tip {
    let mut tip = Tip {
        kind: match entry.kind {
            TileKind::Part | TileKind::More => "part",
            TileKind::Item => "item",
            TileKind::Free => "free",
        }
        .into(),
        slot: entry.slot,
        tag: entry.tag.clone(),
        name: entry.name.clone(),
        count: entry.count,
        value: fmt_k(entry.tokens),
        pct: pct(
            entry.tokens,
            if entry.kind == TileKind::Free {
                scale_tokens
            } else {
                prompt_tokens
            },
        ),
        ..Default::default()
    };
    let (ranks, total) = match entry.kind {
        TileKind::Part => (
            (0..sorted.len().min(TIP_ROWS)).collect::<Vec<_>>(),
            sorted.len(),
        ),
        TileKind::More => (
            entry.its.iter().copied().take(TIP_ROWS).collect(),
            entry.its.len(),
        ),
        _ => (Vec::new(), 0),
    };
    tip.more = total.saturating_sub(ranks.len()).min(i32::MAX as usize) as i32;
    for rank in ranks {
        if let Some(item) = sorted.get(rank) {
            tip.rows.push(TipRow {
                tag: item.tag.clone(),
                name: item.name.clone(),
                count: item.count,
                value: fmt_k(item.tokens),
            });
        }
    }
    tip
}

pub fn fmt_k(value: i64) -> String {
    let value = value.max(0);
    if value >= 1_000_000 {
        let digits = if value >= 10_000_000 { 1 } else { 2 };
        format!("{}M", trim_zeros(value as f64 / 1_000_000.0, digits))
    } else if value >= 1_000 {
        let digits = if value >= 100_000 { 0 } else { 1 };
        format!("{}K", trim_zeros(value as f64 / 1_000.0, digits))
    } else {
        value.to_string()
    }
}

pub fn pct(value: i64, total: i64) -> String {
    let total = total.max(1);
    format!(
        "{}%",
        ((value as f64 / total as f64) * 100.0).round() as i64
    )
}

fn trim_zeros(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    if digits == 0 {
        text
    } else {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[cfg(test)]
mod tests;
