//! Block widgets of the rich editor: GFM table grids, images, chart, mermaid
//! and math cards, and the copy button of code fences.
//!
//! A widget covers one or more source lines (`Widget::lines`). While the caret
//! or selection touches those lines the source is drawn raw instead (see
//! `RichEditor::widget_rendered`), so a widget is only ever a view of the text
//! and always editable by moving into it. Everything here is in element-local
//! px, the same space `rich_editor` uses for its rows.
//!
//! Pure parts (column widths, cell mapping, table edits, image detection) are
//! unit-tested at the bottom of this file.

#![allow(dead_code)]

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, fill, img, point, px, quad, size, transparent_black, AnyElement, App, AvailableSpace,
    BorderStyle, Bounds, Font, FontStyle, FontWeight, Hsla, Pixels, Point, Rgba, SharedString,
    StrikethroughStyle, TextRun, UnderlineStyle, Window, WindowTextSystem,
};

use crate::chart;
use crate::rich_editor::{cover, Rect};
use crate::rich_model::{
    self, Block, BlockKind, DisplayLine, InlineKind, InlineStyle, Line, LineKind, Model,
};
use crate::rich_ops::{self, Align, Edit};
use crate::theme::Theme;
use crate::wrap_layout::{ShapeCache, WrappedText};

// ---------------------------------------------------------------- metrics

const CELL_SIZE: f32 = 14.0;
const CELL_LH: f32 = 20.0;
const CELL_PAD_X: f32 = 8.0;
const CELL_PAD_Y: f32 = 5.0;
const MIN_COL: f32 = 56.0;
/// Space right of a table for the row and column controls.
const STRIP_W: f32 = 24.0;
const TABLE_TOP: f32 = 6.0;
/// Space under a table for the column controls and the add-row button.
const CONTROLS_H: f32 = 26.0;
const BUTTON_W: f32 = 18.0;
/// The chart's full-screen button.
const FULLSCREEN_BTN: f32 = 24.0;
const WIDGET_BOTTOM: f32 = 4.0;
const IMG_TOP: f32 = 6.0;
const IMG_MAX_H: f32 = 560.0;
const URL_IMG_W: f32 = 640.0;
const URL_IMG_H: f32 = 240.0;
const FALLBACK_W: f32 = 420.0;
const FALLBACK_H: f32 = 34.0;
const CAPTION_SIZE: f32 = 11.0;
const CAPTION_LH: f32 = 16.0;
const CARD_TOP: f32 = 6.0;
const CARD_PAD: f32 = 12.0;
const CARD_LABEL_LH: f32 = 16.0;
const CODE_SIZE: f32 = 12.5;
const CODE_LH: f32 = 18.0;
const FENCE_BUTTON_H: f32 = 17.0;
const WIDGET_GAP: f32 = 8.0;

pub const MERMAID_LABEL: &str = "Mermaid Diagram";
pub const MATH_LABEL: &str = "LaTeX Math";

use std::sync::atomic::{AtomicBool, Ordering};

static MERMAID_ENABLED: AtomicBool = AtomicBool::new(true);
static KATEX_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn is_mermaid_enabled() -> bool {
    MERMAID_ENABLED.load(Ordering::Relaxed)
}

pub fn set_mermaid_enabled(on: bool) {
    MERMAID_ENABLED.store(on, Ordering::Relaxed);
}

pub fn is_katex_enabled() -> bool {
    KATEX_ENABLED.load(Ordering::Relaxed)
}

pub fn set_katex_enabled(on: bool) {
    KATEX_ENABLED.store(on, Ordering::Relaxed);
}

// ---------------------------------------------------------------- classification

/// The widget kinds. A block of one of these kinds is drawn as a widget while
/// the caret is away from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidgetKind {
    Table,
    Image,
    Chart,
    Mermaid,
    Math,
}

/// Which widget (if any) owns source line `i`, as its line range. `charts`
/// mirrors the chart extension: with it off, a chart fence stays a code block.
pub fn widget_span(
    model: &Model,
    blocks: &[Block],
    block_of: &[usize],
    content: &str,
    charts: bool,
    i: usize,
) -> Option<(Range<usize>, WidgetKind)> {
    let line = model.lines.get(i)?;
    if line.kind == LineKind::Paragraph && image_line(content, line).is_some() {
        return Some((i..i + 1, WidgetKind::Image));
    }
    let block = blocks.get(*block_of.get(i)?)?;
    let kind = match &block.kind {
        BlockKind::Table => WidgetKind::Table,
        BlockKind::CodeBlock { lang } => match lang.to_ascii_lowercase().as_str() {
            "mermaid" if is_mermaid_enabled() => WidgetKind::Mermaid,
            "math" | "latex" | "katex" | "tex" if is_katex_enabled() => WidgetKind::Math,
            "chart" | "chartjs" if charts => WidgetKind::Chart,
            _ => return None,
        },
        _ => return None,
    };
    Some((block.lines.clone(), kind))
}

/// `Some((alt, url))` when the line holds nothing but `![alt](url)`.
pub fn image_line(content: &str, line: &Line) -> Option<(String, String)> {
    if line.inlines.len() != 1 {
        return None;
    }
    let inl = &line.inlines[0];
    let InlineKind::Image { url } = &inl.kind else {
        return None;
    };
    let trimmed_end = line.range.start + content[line.range.clone()].trim_end().len();
    if inl.range.start != line.content_start || inl.range.end != trimmed_end {
        return None;
    }
    if url.is_empty() || inl.close.is_empty() {
        return None;
    }
    let alt = content[inl.open.end..inl.close.start].to_string();
    Some((alt, content[url.clone()].to_string()))
}

/// Where an image comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageSource {
    File(PathBuf),
    Url(String),
}

/// A local path is relative to the markdown file; remote URLs are handed to
/// gpui; `file://` URLs and percent-encoded paths are decoded via `os`;
/// data URLs and missing files give `None` (the alt-text box is drawn).
pub fn resolve_image(url: &str, base: Option<&Path>) -> Option<ImageSource> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return Some(ImageSource::Url(url.to_string()));
    }
    if url.is_empty() || url.starts_with("data:") {
        return None;
    }
    if url.len() >= 5 && url[..5].eq_ignore_ascii_case("file:") {
        let path = PathBuf::from(crate::os::file_url_to_path(url)?);
        return path.exists().then_some(ImageSource::File(path));
    }
    let trimmed = url.split(['#', '?']).next().unwrap_or(url);
    let decoded = crate::os::percent_decode(trimmed)?;
    let path = Path::new(&decoded);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base?.parent()?.join(path)
    };
    path.exists().then_some(ImageSource::File(path))
}

/// Size of an image drawn in a column of `col_w`: its natural size, shrunk to
/// the column width and to `IMG_MAX_H` tall, keeping the aspect ratio.
pub fn image_size(natural: (f32, f32), col_w: f32) -> (f32, f32) {
    image_size_capped(natural, col_w, IMG_MAX_H, URL_IMG_W, URL_IMG_H)
}

fn image_size_capped(
    natural: (f32, f32),
    col_w: f32,
    max_h: f32,
    fallback_w: f32,
    fallback_h: f32,
) -> (f32, f32) {
    let (nw, nh) = natural;
    if nw <= 0.0 || nh <= 0.0 {
        return (col_w.min(fallback_w), fallback_h);
    }
    let mut w = nw.min(col_w);
    let mut h = w * nh / nw;
    if h > max_h {
        h = max_h;
        w = h * nw / nh;
    }
    (w, h)
}

/// Display size of an image widget, honoring a live drag override or an explicit
/// `|W` / `|WxH` suffix (without the `IMG_MAX_H` cap), or the natural size capped
/// like [`image_size`]. `scale` is the editor zoom: natural and explicit sizes
/// and the fallback box scale with it; a drag override is already in display px.
pub fn image_display_size_scaled(
    natural: Option<(f32, f32)>,
    explicit: Option<crate::rich_images::ImageSizeSpec>,
    override_w: Option<f32>,
    col_w: f32,
    scale: f32,
) -> (f32, f32) {
    let (url_w, url_h, max_h) = (URL_IMG_W * scale, URL_IMG_H * scale, IMG_MAX_H * scale);
    let known = natural
        .filter(|&(nw, nh)| nw > 0.0 && nh > 0.0)
        .map(|(nw, nh)| (nw * scale, nh * scale));
    if let Some(ow) = override_w {
        let w = ow.clamp(
            crate::rich_images::MIN_IMAGE_WIDTH,
            col_w.max(crate::rich_images::MIN_IMAGE_WIDTH),
        );
        let h = if let Some((nw, nh)) = known {
            w * nh / nw
        } else if let Some(spec) = explicit {
            let eh = spec.height.map(|h| h as f32 * scale).unwrap_or(url_h);
            w * eh / (spec.width as f32 * scale).max(1.0)
        } else {
            w * url_h / url_w
        };
        return (w, h.max(16.0));
    }
    if let Some(spec) = explicit {
        let spec_w = (spec.width as f32 * scale).max(1.0);
        let w = spec_w.min(col_w).max(1.0);
        let h = if let Some((nw, nh)) = known {
            w * nh / nw
        } else if let Some(eh) = spec.height {
            (eh as f32 * scale) * (w / spec_w)
        } else {
            w * url_h / url_w
        };
        return (w, h.max(1.0));
    }
    match known {
        Some(n) => image_size_capped(n, col_w, max_h, url_w, url_h),
        None => (col_w.min(url_w), url_h),
    }
}

/// [`image_display_size_scaled`] at zoom 1.0.
#[cfg(test)]
pub fn image_display_size(
    natural: Option<(f32, f32)>,
    explicit: Option<crate::rich_images::ImageSizeSpec>,
    override_w: Option<f32>,
    col_w: f32,
) -> (f32, f32) {
    image_display_size_scaled(natural, explicit, override_w, col_w, 1.0)
}

// ---------------------------------------------------------------- table model

/// A GFM table read from the source: cell text ranges, absolute source offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SrcTable {
    pub aligns: Vec<Align>,
    /// `rows[0]` is the header, the rest are body rows. Every row has
    /// `aligns.len()` cells; a cell is the trimmed source range of its text
    /// (empty, at the end of its line, when the row is short).
    pub rows: Vec<Vec<Range<usize>>>,
    /// Untrimmed pipe-delimited cell spans corresponding to `rows`.
    pub raw_rows: Vec<Vec<Range<usize>>>,
}

impl SrcTable {
    pub fn cols(&self) -> usize {
        self.aligns.len()
    }
}

/// Reads the lines of one table block (header, delimiter, body rows).
pub fn parse_table(content: &str, lines: &[Line]) -> SrcTable {
    let delim = lines.get(1).map(|l| &content[l.range.clone()]);
    let mut aligns = delim.and_then(rich_ops::delim_aligns).unwrap_or_default();
    let mut raw: Vec<(Vec<Range<usize>>, Vec<Range<usize>>, usize)> = Vec::new();
    for (k, line) in lines.iter().enumerate() {
        if k == 1 {
            continue;
        }
        let text = &content[line.range.clone()];
        let base = line.range.start;
        let spans = rich_ops::cell_spans_rel(text);
        let raw_cells = spans.iter().map(|&(a, b)| base + a..base + b).collect();
        let cells = spans
            .into_iter()
            .map(|sp| {
                let (a, b) = rich_ops::trim_span(text, sp);
                base + a..base + b
            })
            .collect();
        raw.push((cells, raw_cells, line.range.end));
    }
    let n = aligns
        .len()
        .max(
            raw.iter()
                .map(|(cells, _, _)| cells.len())
                .max()
                .unwrap_or(0),
        )
        .max(1);
    aligns.resize(n, Align::Default);
    let mut rows = Vec::with_capacity(raw.len());
    let mut raw_rows = Vec::with_capacity(raw.len());
    for (mut cells, mut raw_cells, end) in raw {
        cells.resize(n, end..end);
        raw_cells.resize(n, end..end);
        rows.push(cells);
        raw_rows.push(raw_cells);
    }
    SrcTable {
        aligns,
        rows,
        raw_rows,
    }
}

/// The (row, column) of the cell whose source range holds `offset`.
pub fn cell_for(t: &SrcTable, offset: usize) -> Option<(usize, usize)> {
    for (r, row) in t.rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if cell.start <= offset && offset <= cell.end {
                return Some((r, c));
            }
        }
    }
    None
}

/// A structural table command, as the widget's controls issue them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableOp {
    /// After the last body row.
    AddRow,
    /// After the last column.
    AddCol,
    /// Body row `r` (`r >= 1`).
    DelRow(usize),
    /// Column `c`.
    DelCol(usize),
    /// Set alignment of column `c`.
    Align(usize, Align),
    /// Insert an empty row above or below row `r`.
    InsertRow { r: usize, below: bool },
    /// Insert an empty column left or right of column `c`.
    InsertCol { c: usize, right: bool },
    /// Move body row `r` (`r >= 1`) by `delta`.
    MoveRow(usize, isize),
    /// Move column `c` by `delta`.
    MoveCol(usize, isize),
}

/// The `rich_ops` edit for a table command. The caret is put in the cell the
/// command works on, because `rich_ops` finds the table from the caret.
pub fn table_op_edit(content: &str, t: &SrcTable, op: TableOp) -> Option<Edit> {
    let last_row = t.rows.len().checked_sub(1)?;
    let cols = t.cols();
    let (r, c) = match op {
        TableOp::AddRow => (last_row, 0),
        TableOp::AddCol => (0, cols.checked_sub(1)?),
        TableOp::DelRow(r) if r >= 1 && r <= last_row => (r, 0),
        TableOp::DelRow(_) => return None,
        TableOp::DelCol(c) if c < cols => (0, c),
        TableOp::DelCol(_) => return None,
        TableOp::Align(c, _) if c < cols => (0, c),
        TableOp::Align(_, _) => return None,
        TableOp::InsertRow { r, .. } if r <= last_row => (r, 0),
        TableOp::InsertRow { .. } => return None,
        TableOp::InsertCol { c, .. } if c < cols => (0, c),
        TableOp::InsertCol { .. } => return None,
        TableOp::MoveRow(r, _) if r >= 1 && r <= last_row => (r, 0),
        TableOp::MoveRow(_, _) => return None,
        TableOp::MoveCol(c, _) if c < cols => (0, c),
        TableOp::MoveCol(_, _) => return None,
    };
    let at = t.rows.get(r)?.get(c)?.start;
    let sel = at..at;
    match op {
        TableOp::AddRow => rich_ops::table_add_row(content, sel),
        TableOp::AddCol => rich_ops::table_add_col(content, sel),
        TableOp::DelRow(_) => rich_ops::table_delete_row(content, sel),
        TableOp::DelCol(_) => rich_ops::table_delete_col(content, sel),
        TableOp::Align(_, align) => rich_ops::table_set_align(content, sel, align),
        TableOp::InsertRow { below, .. } => rich_ops::table_insert_row(content, sel, !below),
        TableOp::InsertCol { right, .. } => rich_ops::table_insert_col(content, sel, !right),
        TableOp::MoveRow(_, delta) => rich_ops::table_move_row(content, sel, delta),
        TableOp::MoveCol(_, delta) => rich_ops::table_move_col(content, sel, delta),
    }
}

// ---------------------------------------------------------------- pure layout

/// Column widths for `natural` content widths. Columns are at least `min`.
/// Narrower content is stretched to fill `avail`; wider content shrinks
/// proportionally to its room above `min`. When even the minimum does not fit,
/// the columns stay at `min` and the table overflows.
pub fn column_widths(natural: &[f32], min: f32, avail: f32) -> Vec<f32> {
    let mut w: Vec<f32> = natural.iter().map(|&n| n.max(min)).collect();
    if w.is_empty() {
        return w;
    }
    let sum: f32 = w.iter().sum();
    if sum > avail {
        let excess = sum - avail;
        let room: f32 = w.iter().map(|x| x - min).sum();
        if room > 0.0 {
            let k = (excess / room).min(1.0);
            for x in w.iter_mut() {
                *x -= (*x - min) * k;
            }
        }
    } else if sum > 0.0 && sum < avail {
        let k = avail / sum;
        for x in w.iter_mut() {
            *x *= k;
        }
    }
    w
}

/// Index of the cell that holds `v` between `edges` (ascending, `n + 1` edges
/// for `n` cells). Points outside the edges give `None`.
pub fn cell_index(edges: &[f32], v: f32) -> Option<usize> {
    if edges.len() < 2 || v < edges[0] || v >= edges[edges.len() - 1] {
        return None;
    }
    Some(edges.partition_point(|&e| e <= v) - 1)
}

/// Where a widget sits when the pointer is over it: the table row and column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hover {
    /// First source line of the widget.
    pub line: usize,
    pub row: Option<usize>,
    pub col: Option<usize>,
}

// ---------------------------------------------------------------- widgets

/// A piece of text drawn at an element-local origin.
pub struct Label {
    pub para: Rc<WrappedText>,
    pub x: f32,
    pub y: f32,
}

pub struct TableCell {
    /// Trimmed source range; the display text is the source text of this range.
    pub src: Range<usize>,
    pub disp: DisplayLine,
    pub para: Rc<WrappedText>,
    /// Element-local origin of the text.
    pub x: f32,
    pub y: f32,
}

pub struct TableBody {
    pub frame: Rect,
    /// Element-local x of each column edge (`cols + 1` values).
    pub col_edges: Vec<f32>,
    /// Element-local y of each row edge (`rows + 1` values).
    pub row_edges: Vec<f32>,
    pub cells: Vec<Vec<TableCell>>,
    pub hover_row: Option<usize>,
}

pub enum Body {
    Table(TableBody),
    /// `source` is `None` for the alt-text box.
    Image {
        rect: Rect,
        source: Option<ImageSource>,
        labels: Vec<Label>,
        alt: String,
        handle: Option<Rect>,
        show_handle: bool,
        dragging: bool,
    },
    Card {
        rect: Rect,
        labels: Vec<Label>,
    },
    Chart {
        rect: Rect,
        src: String,
    },
    Diagram {
        rect: Rect,
        path: PathBuf,
    },
}

/// A small control drawn on a widget or a code fence.
pub struct Button {
    pub rect: Rect,
    pub label: Rc<WrappedText>,
    /// Element-local origin of the label.
    pub at: (f32, f32),
    pub action: Action,
    /// A Hugeicons id drawn at `icon_rect` (element-local) next to or instead of the label.
    pub icon: Option<&'static str>,
    pub icon_rect: Rect,
    /// The label is not drawn (the icon says it all).
    pub icon_only: bool,
}

/// What a control does. Line numbers are the first source line of the widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Copies the code of the fence that starts on this line.
    CopyCode(usize),
    /// Opens the language picker for the collapsed fence that starts on this line.
    CodeLang(usize),
    /// Opens the chart or diagram that starts on this line full screen.
    Fullscreen(usize),
    Table(usize, TableOp),
    /// Toggles folding of the heading or list item at this line.
    ToggleFold(usize),
}

pub struct Widget {
    pub kind: WidgetKind,
    pub lines: Range<usize>,
    /// The whole widget, controls included.
    pub rect: Rect,
    /// Caret offset when the widget is entered without a cell.
    pub enter: usize,
    pub body: Body,
    pub buttons: Vec<Button>,
}

impl Widget {
    /// The caret offset for a click at element-local `(x, y)`: the cell's
    /// source position for a table, otherwise the widget's entry offset.
    pub fn caret_at(&self, x: f32, y: f32) -> usize {
        if let Body::Table(tb) = &self.body {
            let rows = tb.row_edges.len().saturating_sub(1);
            let cols = tb.col_edges.len().saturating_sub(1);
            if rows > 0 && cols > 0 {
                let clamped_x = x.clamp(tb.col_edges[0], tb.col_edges[cols] - 0.1);
                let clamped_y = y.clamp(tb.row_edges[0], tb.row_edges[rows] - 0.1);
                let r = cell_index(&tb.row_edges, clamped_y)
                    .unwrap_or(0)
                    .min(rows - 1);
                let c = cell_index(&tb.col_edges, clamped_x)
                    .unwrap_or(0)
                    .min(cols - 1);
                let cell = &tb.cells[r][c];
                let (idx, _) = cell.para.hit_test(point(px(x - cell.x), px(y - cell.y)));
                return cell.src.start + rich_model::display_to_source(&cell.disp, idx);
            }
        }
        self.enter
    }

    /// The (row, column) under a point, for hover. Rows are found by height
    /// alone so the row control in the right strip works; columns need `x`
    /// inside the table.
    pub fn cell_hover(&self, x: f32, y: f32) -> (Option<usize>, Option<usize>) {
        match &self.body {
            Body::Table(tb) => (cell_index(&tb.row_edges, y), cell_index(&tb.col_edges, x)),
            _ => (None, None),
        }
    }
}

// ---------------------------------------------------------------- state

/// Per-editor state the widgets read: the file (for relative images), the
/// chart extension switch, the hovered control target, the last copy.
pub struct BlockState {
    pub file_path: Option<PathBuf>,
    pub charts: bool,
    pub mermaid: bool,
    pub katex: bool,
    /// Natural size of each image file, by path. `None` when unreadable.
    pub dims: HashMap<String, Option<(f32, f32)>>,
    pub hover: Option<Hover>,
    /// The fence copied last and when; shows "Copied" for about a second.
    pub copied: Option<(usize, std::time::Instant)>,
    /// Active drag state while resizing an image widget.
    pub image_resize: Option<crate::rich_images::ImageResizeDrag>,
}

impl Default for BlockState {
    fn default() -> Self {
        Self {
            file_path: None,
            charts: false,
            mermaid: true,
            katex: true,
            dims: HashMap::new(),
            hover: None,
            copied: None,
            image_resize: None,
        }
    }
}

// ---------------------------------------------------------------- building

/// Everything a widget needs to shape and measure itself.
pub struct Ctx<'a> {
    pub content: &'a str,
    pub lines: &'a [Line],
    pub blocks: &'a [Block],
    pub block_of: &'a [usize],
    pub ts: &'a WindowTextSystem,
    pub shapes: &'a mut ShapeCache,
    pub body: Font,
    pub mono: Font,
    pub theme: &'a Theme,
    pub col_left: f32,
    pub col_w: f32,
    pub scale: f32,
    /// The markdown file, for relative image paths.
    pub base: Option<&'a Path>,
    pub dims: &'a mut HashMap<String, Option<(f32, f32)>>,
    pub hover: Option<Hover>,
    /// First line of the code fence whose copy button shows "Copied".
    pub copied: Option<usize>,
    pub selection: Range<usize>,
    pub image_resize: Option<crate::rich_images::ImageResizeDrag>,
}

impl<'a> Ctx<'a> {
    fn s(&self, v: f32) -> f32 {
        v * self.scale
    }
}

fn text_width(p: &WrappedText) -> f32 {
    f32::from(p.position_for_index(p.len(), false).x)
}

fn tint(c: Rgba, alpha: f32) -> Hsla {
    let mut h: Hsla = c.into();
    h.a = alpha;
    h
}

/// Display of one table cell (or any inline text): its markers are concealed
/// the same way a paragraph's are. The text is `cell` on its own.
pub fn cell_display(cell: &str, sel: Option<Range<usize>>) -> DisplayLine {
    let model = rich_model::parse(cell);
    let inlines = model
        .lines
        .first()
        .map(|l| l.inlines.clone())
        .unwrap_or_default();
    let line = Line {
        range: 0..cell.len(),
        content_start: 0,
        marker: 0..0,
        kind: LineKind::Paragraph,
        inlines,
    };
    rich_model::display_line(cell, &line, sel)
}

/// Text runs for a display line: inline styles over one base font and colour.
fn runs_for(
    disp: &DisplayLine,
    base: &Font,
    mono: &Font,
    colour: Rgba,
    bold: bool,
    t: &Theme,
) -> Vec<TextRun> {
    cover(disp.text.len(), &disp.styles)
        .into_iter()
        .map(|(len, st)| {
            let st: InlineStyle = st.unwrap_or_default();
            let mut font = if st.code { mono.clone() } else { base.clone() };
            if st.bold || bold {
                font.weight = FontWeight::BOLD;
            }
            if st.italic {
                font.style = FontStyle::Italic;
            }
            let c: Rgba = if st.marker {
                t.muted
            } else if st.code {
                t.code
            } else if st.link {
                t.accent
            } else {
                colour
            };
            TextRun {
                len,
                font,
                color: c.into(),
                background_color: st.code.then(|| t.hover.into()),
                underline: st.link.then(|| UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(t.accent.into()),
                    wavy: false,
                }),
                strikethrough: st.strike.then(|| StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(t.muted.into()),
                }),
            }
        })
        .collect()
}

fn shape_plain(
    ctx: &mut Ctx,
    text: &str,
    font: Font,
    size_px: f32,
    lh: f32,
    colour: Rgba,
    wrap: Option<f32>,
) -> Rc<WrappedText> {
    let runs = if text.is_empty() {
        Vec::new()
    } else {
        vec![TextRun {
            len: text.len(),
            font,
            color: colour.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }]
    };
    ctx.shapes
        .get_or_shape(ctx.ts, text, px(size_px), &runs, wrap.map(px), px(lh))
}

fn cell_para(
    ctx: &mut Ctx,
    disp: &DisplayLine,
    header: bool,
    wrap: Option<f32>,
) -> Rc<WrappedText> {
    let cell_size = ctx.s(CELL_SIZE);
    let cell_lh = ctx.s(CELL_LH);
    let runs = runs_for(disp, &ctx.body, &ctx.mono, ctx.theme.fg, header, ctx.theme);
    ctx.shapes.get_or_shape(
        ctx.ts,
        &disp.text,
        px(cell_size),
        &runs,
        wrap.map(px),
        px(cell_lh),
    )
}

/// Builds the widget for `kind` over `lines`, placed at element-local `top`.
pub fn build(ctx: &mut Ctx, kind: WidgetKind, lines: Range<usize>, top: f32) -> Widget {
    let hover = ctx.hover.filter(|h| h.line == lines.start);
    match kind {
        WidgetKind::Table => build_table(ctx, lines, top, hover),
        WidgetKind::Image => build_image(ctx, lines, top, hover),
        WidgetKind::Chart => build_chart(ctx, lines, top, hover.is_some()),
        WidgetKind::Mermaid => build_card(ctx, lines, top, WidgetKind::Mermaid, hover.is_some()),
        WidgetKind::Math => build_card(ctx, lines, top, WidgetKind::Math, hover.is_some()),
    }
}

fn button(ctx: &mut Ctx, label: &str, rect: Rect, action: Action, size_px: f32) -> Button {
    let para = shape_plain(
        ctx,
        label,
        ctx.body.clone(),
        size_px,
        rect.h,
        ctx.theme.fg,
        None,
    );
    let tw = text_width(&para);
    // Table controls are glyphs, like the web editor's.
    let icon = match action {
        Action::Table(_, TableOp::AddCol) => Some("column-insert"),
        Action::Table(_, TableOp::AddRow) => Some("row-insert"),
        Action::Table(_, TableOp::DelRow(_)) => Some("row-delete"),
        Action::Table(_, TableOp::DelCol(_)) => Some("column-delete"),
        Action::Fullscreen(_) => Some("full-screen"),
        _ => None,
    };
    let g = (rect.w.min(rect.h) - 6.0).max(10.0);
    Button {
        rect,
        label: para,
        at: (
            rect.x + (rect.w - tw) / 2.0,
            rect.y + (rect.h - size_px * 1.2) / 2.0,
        ),
        action,
        icon,
        icon_rect: Rect {
            x: rect.x + (rect.w - g) / 2.0,
            y: rect.y + (rect.h - g) / 2.0,
            w: g,
            h: g,
        },
        icon_only: icon.is_some(),
    }
}

fn build_table(ctx: &mut Ctx, lines: Range<usize>, top: f32, hover: Option<Hover>) -> Widget {
    let src = parse_table(ctx.content, &ctx.lines[lines.clone()]);
    let n = src.cols();
    let x0 = ctx.col_left;
    let cell_lh = ctx.s(CELL_LH);
    let cell_pad_x = ctx.s(CELL_PAD_X);
    let cell_pad_y = ctx.s(CELL_PAD_Y);
    let min_col = ctx.s(MIN_COL);
    let strip_w = ctx.s(STRIP_W);
    let table_top = ctx.s(TABLE_TOP);
    let controls_h = ctx.s(CONTROLS_H);
    let button_w = ctx.s(BUTTON_W);
    let widget_bottom = ctx.s(WIDGET_BOTTOM);
    let table_w = (ctx.col_w - strip_w).max(min_col);
    let first_line = lines.start;

    // Measure every cell unwrapped to get the natural column widths.
    let mut disps: Vec<Vec<DisplayLine>> = Vec::with_capacity(src.rows.len());
    let mut natural = vec![min_col; n];
    for (r, row) in src.rows.iter().enumerate() {
        let mut drow = Vec::with_capacity(n);
        for c in 0..n {
            let text = &ctx.content[row[c].clone()];
            let cell_range = &row[c];
            let touches =
                ctx.selection.start <= cell_range.end && cell_range.start <= ctx.selection.end;
            let cell_sel = if touches {
                let (a, z) = (
                    ctx.selection.start.min(ctx.selection.end),
                    ctx.selection.start.max(ctx.selection.end),
                );
                let local_start = a.clamp(cell_range.start, cell_range.end) - cell_range.start;
                let local_end = z.clamp(cell_range.start, cell_range.end) - cell_range.start;
                Some(local_start..local_end)
            } else {
                None
            };
            let disp = cell_display(text, cell_sel);
            let para = cell_para(ctx, &disp, r == 0, None);
            natural[c] = natural[c].max(text_width(&para) + 2.0 * cell_pad_x);
            drow.push(disp);
        }
        disps.push(drow);
    }
    let widths = column_widths(&natural, min_col, table_w);
    let mut col_edges = Vec::with_capacity(n + 1);
    let mut x = x0;
    col_edges.push(x);
    for w in &widths {
        x += w;
        col_edges.push(x);
    }

    // Wrap each cell to its column and size each row to its tallest cell.
    let mut paras: Vec<Vec<Rc<WrappedText>>> = Vec::with_capacity(src.rows.len());
    let mut row_edges = Vec::with_capacity(src.rows.len() + 1);
    let mut y = top + table_top;
    row_edges.push(y);
    for (r, drow) in disps.iter().enumerate() {
        let mut prow = Vec::with_capacity(n);
        let mut tallest = cell_lh;
        for c in 0..n {
            let wrap = (widths[c] - 2.0 * cell_pad_x).max(8.0);
            let para = cell_para(ctx, &drow[c], r == 0, Some(wrap));
            tallest = tallest.max(para.height());
            prow.push(para);
        }
        y += tallest + 2.0 * cell_pad_y;
        row_edges.push(y);
        paras.push(prow);
    }
    let table_h = y - (top + table_top);

    let mut cells: Vec<Vec<TableCell>> = Vec::with_capacity(src.rows.len());
    for (r, prow) in paras.into_iter().enumerate() {
        let mut crow = Vec::with_capacity(n);
        for (c, para) in prow.into_iter().enumerate() {
            let inner = widths[c] - 2.0 * cell_pad_x;
            let tw = if para.row_count() == 1 {
                text_width(&para)
            } else {
                0.0
            };
            let off = match src.aligns[c] {
                Align::Right => (inner - tw).max(0.0),
                Align::Center => ((inner - tw) / 2.0).max(0.0),
                _ => 0.0,
            };
            crow.push(TableCell {
                src: src.rows[r][c].clone(),
                disp: disps[r][c].clone(),
                para,
                x: col_edges[c] + cell_pad_x + off,
                y: row_edges[r] + cell_pad_y,
            });
        }
        cells.push(crow);
    }

    let height = table_top + table_h + controls_h + widget_bottom;
    let rect = Rect {
        x: x0,
        y: top,
        w: ctx.col_w,
        h: height,
    };
    let frame = Rect {
        x: x0,
        y: top + table_top,
        w: table_w,
        h: table_h,
    };
    let hover_row = hover.and_then(|h| h.row);
    let hovered = hover.is_some();

    // Controls: a column at the right for rows and the header, a strip under
    // the table for columns and the add-row button.
    let mut buttons = Vec::new();
    let strip_x = x0 + table_w + (strip_w - button_w) / 2.0;
    let bottom_y = *row_edges.last().unwrap_or(&y) + ctx.s(4.0);
    let btn_font = ctx.s(13.0);
    if hovered {
        let add_col = Action::Table(first_line, TableOp::AddCol);
        buttons.push(button(
            ctx,
            "+",
            Rect {
                x: strip_x,
                y: row_edges[0] + ctx.s(3.0),
                w: button_w,
                h: button_w,
            },
            add_col,
            btn_font,
        ));
        let add_row = Action::Table(first_line, TableOp::AddRow);
        buttons.push(button(
            ctx,
            "+",
            Rect {
                x: strip_x,
                y: bottom_y,
                w: button_w,
                h: button_w,
            },
            add_row,
            btn_font,
        ));
    }
    if let Some(r) = hover.and_then(|h| h.row) {
        if r >= 1 && r < src.rows.len() {
            let cy = (row_edges[r] + row_edges[r + 1]) / 2.0 - button_w / 2.0;
            buttons.push(button(
                ctx,
                "×",
                Rect {
                    x: strip_x,
                    y: cy,
                    w: button_w,
                    h: button_w,
                },
                Action::Table(first_line, TableOp::DelRow(r)),
                btn_font,
            ));
        }
    }
    if let Some(c) = hover.and_then(|h| h.col) {
        if n > 1 && c < n {
            let cx = (col_edges[c] + col_edges[c + 1]) / 2.0 - button_w / 2.0;
            buttons.push(button(
                ctx,
                "×",
                Rect {
                    x: cx,
                    y: bottom_y,
                    w: button_w,
                    h: button_w,
                },
                Action::Table(first_line, TableOp::DelCol(c)),
                btn_font,
            ));
        }
    }

    let enter = src
        .rows
        .first()
        .and_then(|r| r.first())
        .map(|r| r.start)
        .unwrap_or(ctx.lines[first_line].range.start);
    Widget {
        kind: WidgetKind::Table,
        lines,
        rect,
        enter,
        body: Body::Table(TableBody {
            frame,
            col_edges,
            row_edges,
            cells,
            hover_row,
        }),
        buttons,
    }
}

fn build_image(ctx: &mut Ctx, lines: Range<usize>, top: f32, hover: Option<Hover>) -> Widget {
    let line = ctx.lines[lines.start].clone();
    let (raw_alt, url) = image_line(ctx.content, &line).unwrap_or_default();
    let (clean_alt, size_spec) = crate::rich_images::parse_image_alt(&raw_alt);
    let clean_alt = clean_alt.to_string();
    let x0 = ctx.col_left;
    let img_top = ctx.s(IMG_TOP);
    let fallback_w = ctx.s(FALLBACK_W);
    let fallback_h = ctx.s(FALLBACK_H);
    let caption_size = ctx.s(CAPTION_SIZE);
    let caption_lh = ctx.s(CAPTION_LH);
    let widget_gap = ctx.s(WIDGET_GAP);
    let source = resolve_image(&url, ctx.base);
    let natural = match &source {
        Some(ImageSource::File(p)) => {
            let key = p.display().to_string();
            *ctx.dims.entry(key).or_insert_with(|| {
                image::image_dimensions(p)
                    .ok()
                    .map(|(w, h)| (w as f32, h as f32))
            })
        }
        _ => None,
    };
    let active_drag = ctx.image_resize.filter(|d| d.line == lines.start);
    let override_w = active_drag.map(|d| d.current_w);
    let mut labels = Vec::new();
    let (rect, source) = match source {
        Some(src) => {
            let (w, h) =
                image_display_size_scaled(natural, size_spec, override_w, ctx.col_w, ctx.scale);
            (
                Rect {
                    x: x0,
                    y: top + img_top,
                    w,
                    h,
                },
                Some(src),
            )
        }
        None => {
            let shown = if clean_alt.is_empty() {
                url.clone()
            } else {
                clean_alt.clone()
            };
            let rect = Rect {
                x: x0,
                y: top + img_top,
                w: ctx.col_w.min(fallback_w),
                h: fallback_h,
            };
            let text = format!("[image] {shown}");
            let fb_lh = ctx.s(16.0);
            let para = shape_plain(
                ctx,
                &text,
                ctx.body.clone(),
                ctx.s(12.0),
                fb_lh,
                ctx.theme.muted,
                None,
            );
            labels.push(Label {
                para,
                x: rect.x + ctx.s(10.0),
                y: rect.y + (fallback_h - fb_lh) / 2.0,
            });
            (rect, None)
        }
    };
    let mut bottom = rect.y + rect.h;
    if source.is_some() && !clean_alt.is_empty() {
        let para = shape_plain(
            ctx,
            &clean_alt,
            ctx.body.clone(),
            caption_size,
            caption_lh,
            ctx.theme.muted,
            Some(ctx.col_w),
        );
        let gap = ctx.s(4.0);
        labels.push(Label {
            para,
            x: x0,
            y: bottom + gap,
        });
        bottom += gap + caption_lh;
    }
    let handle = source
        .is_some()
        .then(|| crate::rich_images::resize_handle_rect(rect));
    let show_handle = handle.is_some() && (hover.is_some() || active_drag.is_some());
    let height = bottom - top + widget_gap;
    Widget {
        kind: WidgetKind::Image,
        lines: lines.clone(),
        rect: Rect {
            x: x0,
            y: top,
            w: ctx.col_w,
            h: height,
        },
        enter: ctx.lines[lines.start].range.start,
        body: Body::Image {
            rect,
            source,
            labels,
            alt: clean_alt,
            handle,
            show_handle,
            dragging: active_drag.is_some(),
        },
        buttons: Vec::new(),
    }
}

/// The source text of a fence's body (its code lines, joined).
pub fn fence_text(content: &str, lines: &[Line], range: Range<usize>) -> String {
    lines[range]
        .iter()
        .filter(|l| matches!(l.kind, LineKind::CodeLine | LineKind::IndentedCode))
        .map(|l| &content[l.range.clone()])
        .collect::<Vec<_>>()
        .join("\n")
}

/// `hovered`: the pointer is over the widget, which is when the full-screen
/// button is shown.
fn build_card(
    ctx: &mut Ctx,
    lines: Range<usize>,
    top: f32,
    kind: WidgetKind,
    hovered: bool,
) -> Widget {
    let dkind = match kind {
        WidgetKind::Mermaid => crate::diagram_cache::DiagramKind::Mermaid,
        WidgetKind::Math => crate::diagram_cache::DiagramKind::Math,
        _ => return build_error_card(ctx, lines, top, kind, "Unsupported diagram kind", ""),
    };
    let text = fence_text(ctx.content, ctx.lines, lines.clone());
    let trimmed = text.trim();
    if trimmed.is_empty() {
        let msg = if dkind == crate::diagram_cache::DiagramKind::Mermaid {
            "the Mermaid block is empty"
        } else {
            "Empty math block"
        };
        return build_error_card(ctx, lines, top, kind, msg, &text);
    }

    match crate::diagram_cache::get_or_render(dkind, &text, ctx.theme) {
        Ok(diagram) => {
            let scaled = (diagram.size.0 * ctx.scale, diagram.size.1 * ctx.scale);
            let (w, h) = crate::diagram_cache::scale_diagram_size(scaled, ctx.col_w);
            let card_top = ctx.s(CARD_TOP);
            let widget_gap = ctx.s(WIDGET_GAP);
            let x = ctx.col_left + ((ctx.col_w - w) / 2.0).max(0.0);
            let rect = Rect {
                x,
                y: top + card_top,
                w,
                h,
            };
            let total_h = card_top + h + widget_gap;
            Widget {
                kind,
                lines: lines.clone(),
                rect: Rect {
                    x: ctx.col_left,
                    y: top,
                    w: ctx.col_w,
                    h: total_h,
                },
                enter: ctx.lines[lines.start].range.start,
                body: Body::Diagram {
                    rect,
                    path: diagram.path,
                },
                // Only Mermaid diagrams open full screen (a formula is small), and
                // the button shows only while the pointer is over the diagram.
                buttons: if kind == WidgetKind::Mermaid && hovered {
                    vec![button(
                        ctx,
                        "",
                        Rect {
                            x: rect.x + rect.w - FULLSCREEN_BTN - 6.0,
                            y: rect.y + 6.0,
                            w: FULLSCREEN_BTN,
                            h: FULLSCREEN_BTN,
                        },
                        Action::Fullscreen(lines.start),
                        12.0,
                    )]
                } else {
                    Vec::new()
                },
            }
        }
        Err(err) => build_error_card(ctx, lines, top, kind, &err, &text),
    }
}

fn build_error_card(
    ctx: &mut Ctx,
    lines: Range<usize>,
    top: f32,
    kind: WidgetKind,
    error: &str,
    source: &str,
) -> Widget {
    let label = format!(
        "{} error: {}",
        if kind == WidgetKind::Mermaid {
            MERMAID_LABEL
        } else {
            MATH_LABEL
        },
        error
    );
    let shown = if source.is_empty() {
        " ".to_string()
    } else {
        source.to_string()
    };
    let x0 = ctx.col_left;
    let card_top = ctx.s(CARD_TOP);
    let card_pad = ctx.s(CARD_PAD);
    let card_label_lh = ctx.s(CARD_LABEL_LH);
    let caption_size = ctx.s(CAPTION_SIZE);
    let code_size = ctx.s(CODE_SIZE);
    let code_lh = ctx.s(CODE_LH);
    let widget_gap = ctx.s(WIDGET_GAP);
    let inner = ctx.col_w - 2.0 * card_pad;
    let label_para = shape_plain(
        ctx,
        &label,
        ctx.body.clone(),
        caption_size,
        card_label_lh,
        ctx.theme.danger,
        Some(inner),
    );
    let code = shape_plain(
        ctx,
        &shown,
        ctx.mono.clone(),
        code_size,
        code_lh,
        ctx.theme.code,
        Some(inner),
    );
    let rect_y = top + card_top;
    let code_y = rect_y + ctx.s(10.0) + card_label_lh + ctx.s(6.0);
    let rect_h = code_y + code.height() + ctx.s(12.0) - rect_y;
    let rect = Rect {
        x: x0,
        y: rect_y,
        w: ctx.col_w,
        h: rect_h,
    };
    Widget {
        kind,
        lines: lines.clone(),
        rect: Rect {
            x: x0,
            y: top,
            w: ctx.col_w,
            h: card_top + rect_h + widget_gap,
        },
        enter: ctx.lines[lines.start].range.start,
        body: Body::Card {
            rect,
            labels: vec![
                Label {
                    para: label_para,
                    x: x0 + card_pad,
                    y: rect_y + ctx.s(10.0),
                },
                Label {
                    para: code,
                    x: x0 + card_pad,
                    y: code_y,
                },
            ],
        },
        buttons: Vec::new(),
    }
}

/// `hovered`: the pointer is over the chart, which is when the full-screen
/// button is shown.
fn build_chart(ctx: &mut Ctx, lines: Range<usize>, top: f32, hovered: bool) -> Widget {
    let src = fence_text(ctx.content, ctx.lines, lines.clone());
    let rect = Rect {
        x: ctx.col_left,
        y: top,
        w: ctx.col_w,
        h: chart::CHART_HEIGHT + 16.0,
    };
    Widget {
        kind: WidgetKind::Chart,
        lines: lines.clone(),
        rect: Rect {
            x: rect.x,
            y: top,
            w: rect.w,
            h: rect.h + ctx.s(WIDGET_GAP),
        },
        enter: ctx.lines[lines.start].range.start,
        body: Body::Chart { rect, src },
        buttons: if hovered {
            vec![button(
                ctx,
                "",
                Rect {
                    x: rect.x + rect.w - FULLSCREEN_BTN - 6.0,
                    y: top + 8.0 + 6.0,
                    w: FULLSCREEN_BTN,
                    h: FULLSCREEN_BTN,
                },
                Action::Fullscreen(lines.start),
                12.0,
            )]
        } else {
            Vec::new()
        },
    }
}

/// The language picker button at the top left of a collapsed code fence
/// starting on `line`. `top` is the element-local top of that fence's first row.
pub fn lang_button(ctx: &mut Ctx, line: usize, lang: &str, top: f32) -> Button {
    let label = crate::rich_lang_picker::badge_label(lang);
    let caption_size = ctx.s(CAPTION_SIZE);
    let caption_lh = ctx.s(CAPTION_LH);
    let btn_h = ctx.s(FENCE_BUTTON_H);
    let para = shape_plain(
        ctx,
        label,
        ctx.body.clone(),
        caption_size,
        caption_lh,
        ctx.theme.muted,
        None,
    );
    let glyph = ctx.s(11.0);
    let pad_x = ctx.s(8.0);
    let gap = ctx.s(3.0);
    let label_w = text_width(&para);
    let w = pad_x + label_w + gap + glyph + pad_x;
    let rect = Rect {
        x: ctx.col_left + ctx.s(8.0),
        y: top + ctx.s(3.0),
        w,
        h: btn_h,
    };
    Button {
        rect,
        label: para,
        at: (rect.x + pad_x, rect.y + (btn_h - caption_lh) / 2.0),
        action: Action::CodeLang(line),
        icon: Some("arrow-down01"),
        icon_rect: Rect {
            x: rect.x + pad_x + label_w + gap,
            y: rect.y + (btn_h - glyph) / 2.0,
            w: glyph,
            h: glyph,
        },
        icon_only: false,
    }
}

/// The copy button at the top right of a code fence that starts on `line`.
/// `top` is the element-local top of that fence's first row.
pub fn copy_button(ctx: &mut Ctx, line: usize, top: f32) -> Button {
    let copied = ctx.copied == Some(line);
    let label = if copied { "Copied" } else { "Copy" };
    let caption_size = ctx.s(CAPTION_SIZE);
    let caption_lh = ctx.s(CAPTION_LH);
    let btn_h = ctx.s(FENCE_BUTTON_H);
    let para = shape_plain(
        ctx,
        label,
        ctx.body.clone(),
        caption_size,
        caption_lh,
        ctx.theme.muted,
        None,
    );
    let glyph = ctx.s(12.0);
    let pad_x = ctx.s(8.0);
    let gap = ctx.s(4.0);
    let w = text_width(&para) + 2.0 * pad_x + glyph + gap;
    let right = ctx.col_left + ctx.col_w - pad_x;
    let rect = Rect {
        x: right - w,
        y: top + ctx.s(3.0),
        w,
        h: btn_h,
    };
    Button {
        rect,
        label: para,
        at: (
            rect.x + pad_x + glyph + gap,
            rect.y + (btn_h - caption_lh) / 2.0,
        ),
        action: Action::CopyCode(line),
        icon: Some(if copied { "tick02" } else { "copy01" }),
        icon_rect: Rect {
            x: rect.x + pad_x,
            y: rect.y + (btn_h - glyph) / 2.0,
            w: glyph,
            h: glyph,
        },
        icon_only: false,
    }
}

/// Gutter chevron control for a foldable heading or list item at `line`.
pub fn fold_button(ctx: &mut Ctx, line: usize, x: f32, y: f32, size: f32, folded: bool) -> Button {
    let para = shape_plain(
        ctx,
        "",
        ctx.body.clone(),
        CAPTION_SIZE,
        CAPTION_LH,
        ctx.theme.muted,
        None,
    );
    let glyph = 12.0_f32.min(size);
    Button {
        rect: Rect {
            x,
            y,
            w: size,
            h: size,
        },
        label: para,
        at: (x, y),
        action: Action::ToggleFold(line),
        icon: Some(if folded {
            "arrow-right01"
        } else {
            "arrow-down01"
        }),
        icon_rect: Rect {
            x: x + (size - glyph) / 2.0,
            y: y + (size - glyph) / 2.0,
            w: glyph,
            h: glyph,
        },
        icon_only: true,
    }
}

// ---------------------------------------------------------------- painting

fn at(bounds: Bounds<Pixels>, x: f32, y: f32) -> Point<Pixels> {
    point(bounds.left() + px(x), bounds.top() + px(y))
}

fn abs(bounds: Bounds<Pixels>, r: Rect) -> Bounds<Pixels> {
    Bounds::new(at(bounds, r.x, r.y), size(px(r.w), px(r.h)))
}

/// Draws a widget's own background, grid and text. Its embedded element (chart,
/// picture) is drawn separately from [`embed`].
pub fn paint_widget(
    w: &Widget,
    bounds: Bounds<Pixels>,
    t: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    match &w.body {
        Body::Table(tb) => {
            let frame = abs(bounds, tb.frame);
            let rows = tb.row_edges.len() - 1;
            let cols = tb.col_edges.len() - 1;
            if let Some(r) = tb.hover_row {
                if r < rows {
                    let y0 = tb.row_edges[r];
                    let h = tb.row_edges[r + 1] - y0;
                    window.paint_quad(fill(
                        Bounds::new(at(bounds, tb.frame.x, y0), size(px(tb.frame.w), px(h))),
                        tint(t.accent, 0.08),
                    ));
                }
            }
            // Header shading, then zebra striping on every second body row.
            let header_h = tb.row_edges[1] - tb.row_edges[0];
            window.paint_quad(fill(
                Bounds::new(
                    at(bounds, tb.frame.x, tb.row_edges[0]),
                    size(px(tb.frame.w), px(header_h)),
                ),
                t.hover,
            ));
            for r in (2..rows).step_by(2) {
                let y0 = tb.row_edges[r];
                let h = tb.row_edges[r + 1] - y0;
                window.paint_quad(fill(
                    Bounds::new(at(bounds, tb.frame.x, y0), size(px(tb.frame.w), px(h))),
                    t.surface,
                ));
            }
            for r in 1..rows {
                let y = tb.row_edges[r];
                window.paint_quad(fill(
                    Bounds::new(at(bounds, tb.frame.x, y), size(px(tb.frame.w), px(1.0))),
                    t.border,
                ));
            }
            for c in 1..cols {
                let x = tb.col_edges[c];
                window.paint_quad(fill(
                    Bounds::new(at(bounds, x, tb.frame.y), size(px(1.0), px(tb.frame.h))),
                    t.border,
                ));
            }
            window.paint_quad(quad(
                frame,
                px(6.0),
                transparent_black(),
                px(1.0),
                t.border,
                BorderStyle::default(),
            ));
            for row in &tb.cells {
                for cell in row {
                    cell.para.paint(window, cx, at(bounds, cell.x, cell.y));
                }
            }
        }
        Body::Image {
            rect,
            source,
            labels,
            ..
        } => {
            if source.is_none() {
                window.paint_quad(quad(
                    abs(bounds, *rect),
                    px(6.0),
                    t.hover,
                    px(0.0),
                    transparent_black(),
                    BorderStyle::default(),
                ));
            }
            for l in labels {
                l.para.paint(window, cx, at(bounds, l.x, l.y));
            }
        }
        Body::Card { rect, labels } => {
            window.paint_quad(quad(
                abs(bounds, *rect),
                px(6.0),
                t.surface,
                px(1.0),
                t.border,
                BorderStyle::default(),
            ));
            for l in labels {
                l.para.paint(window, cx, at(bounds, l.x, l.y));
            }
        }
        Body::Chart { .. } | Body::Diagram { .. } => {}
    }
    // A chart's controls paint after the chart itself (`paint_embed_buttons`).
    if matches!(w.body, Body::Chart { .. } | Body::Diagram { .. }) {
        return;
    }
    for b in &w.buttons {
        let r = abs(bounds, b.rect);
        window.paint_quad(quad(
            r,
            r.size.width.min(r.size.height) / 2.0,
            t.surface,
            px(1.0),
            t.border,
            BorderStyle::default(),
        ));
        paint_button_face(b, bounds, t, window, cx);
    }
}

/// The controls of a widget whose body is an embedded element (a chart,
/// diagram, or hovered image resize handle), drawn over it.
pub fn paint_embed_buttons(
    w: &Widget,
    bounds: Bounds<Pixels>,
    t: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    if let Body::Image {
        handle: Some(handle),
        show_handle: true,
        dragging,
        ..
    } = &w.body
    {
        crate::rich_images::paint_resize_handle(*handle, *dragging, bounds, t, window);
        return;
    }
    if !matches!(w.body, Body::Chart { .. } | Body::Diagram { .. }) {
        return;
    }
    for b in &w.buttons {
        paint_button(b, bounds, t, window, cx);
    }
}

/// The glyph and label of a control, on top of its already painted frame.
fn paint_button_face(
    b: &Button,
    bounds: Bounds<Pixels>,
    t: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    if !b.icon_only {
        b.label.paint(window, cx, at(bounds, b.at.0, b.at.1));
    }
    if let Some(name) = b.icon {
        let _ = window.paint_svg(
            abs(bounds, b.icon_rect),
            SharedString::from(format!("icons/{name}.svg")),
            None,
            gpui::TransformationMatrix::default(),
            t.muted.into(),
            cx,
        );
    }
}

/// Paints a code fence's copy button.
pub fn paint_button(
    b: &Button,
    bounds: Bounds<Pixels>,
    t: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    if !matches!(b.action, Action::ToggleFold(_)) {
        let r = abs(bounds, b.rect);
        window.paint_quad(quad(
            r,
            r.size.width.min(r.size.height) / 2.0,
            t.surface,
            px(1.0),
            t.border,
            BorderStyle::default(),
        ));
    }
    paint_button_face(b, bounds, t, window, cx);
}

/// The element a widget draws with (a chart, a picture), laid out and
/// prepainted at the widget's place. `None` when the widget draws everything
/// itself. Called from prepaint; the result is painted with `.paint`.
pub fn embed(
    w: &Widget,
    bounds: Bounds<Pixels>,
    t: &Theme,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let (rect, mut el) = match &w.body {
        Body::Chart { rect, src } => (*rect, chart::render(src, t)),
        Body::Image {
            rect,
            source: Some(source),
            alt,
            ..
        } => {
            let (rw, rh) = (rect.w, rect.h);
            let fallback_colour = t.hover;
            let muted = t.muted;
            let shown: SharedString = if alt.is_empty() {
                "[image]".into()
            } else {
                format!("[image] {alt}").into()
            };
            let el = match source {
                ImageSource::File(p) => img(p.clone()),
                ImageSource::Url(u) => img(u.clone()),
            };
            let el = el
                .w(px(rw))
                .h(px(rh))
                .rounded(px(6.0))
                .with_fallback(move || {
                    div()
                        .w(px(rw))
                        .h(px(rh))
                        .rounded(px(6.0))
                        .bg(fallback_colour)
                        .text_color(muted)
                        .text_size(px(12.0))
                        .px(px(10.0))
                        .pt(px(8.0))
                        .child(shown.clone())
                        .into_any_element()
                });
            (*rect, el.into_any_element())
        }
        Body::Diagram { rect, path } => {
            let (rw, rh) = (rect.w, rect.h);
            let fallback_colour = t.surface;
            let muted = t.muted;
            let el = img(path.clone())
                .w(px(rw))
                .h(px(rh))
                .rounded(px(6.0))
                .with_fallback(move || {
                    div()
                        .w(px(rw))
                        .h(px(rh))
                        .rounded(px(6.0))
                        .bg(fallback_colour)
                        .text_color(muted)
                        .text_size(px(12.0))
                        .px(px(10.0))
                        .pt(px(8.0))
                        .child("[diagram]")
                        .into_any_element()
                });
            (*rect, el.into_any_element())
        }
        _ => return None,
    };
    el.prepaint_as_root(
        at(bounds, rect.x, rect.y),
        size(
            AvailableSpace::Definite(px(rect.w)),
            AvailableSpace::Definite(px(rect.h)),
        ),
        window,
        cx,
    );
    Some(el)
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_editor::touches;
    use crate::rich_model::parse;

    fn lines_of(src: &str) -> (Model, Vec<Block>, Vec<usize>) {
        let m = parse(src);
        let blocks = m.blocks();
        let mut block_of = vec![0; m.lines.len()];
        for (b, block) in blocks.iter().enumerate() {
            for i in block.lines.clone() {
                block_of[i] = b;
            }
        }
        (m, blocks, block_of)
    }

    #[test]
    fn column_widths_fill_the_available_width() {
        let w = column_widths(&[100.0, 50.0], 56.0, 300.0);
        assert!((w.iter().sum::<f32>() - 300.0).abs() < 1e-3, "{w:?}");
        assert!(w[0] > w[1], "proportional to content");
    }

    #[test]
    fn column_widths_shrink_wide_columns_but_not_below_min() {
        let w = column_widths(&[400.0, 200.0], 56.0, 300.0);
        assert!((w.iter().sum::<f32>() - 300.0).abs() < 1e-3, "{w:?}");
        assert!(w.iter().all(|&x| x >= 56.0));
        let tight = column_widths(&[400.0, 400.0, 400.0], 56.0, 100.0);
        assert!(
            tight.iter().all(|&x| (x - 56.0).abs() < 1e-3),
            "min floor holds: {tight:?}"
        );
        assert!(column_widths(&[], 56.0, 10.0).is_empty());
    }

    #[test]
    fn cell_index_maps_points_to_cells() {
        let edges = [0.0, 10.0, 25.0];
        assert_eq!(cell_index(&edges, 0.0), Some(0));
        assert_eq!(cell_index(&edges, 9.9), Some(0));
        assert_eq!(cell_index(&edges, 10.0), Some(1));
        assert_eq!(cell_index(&edges, 24.9), Some(1));
        assert_eq!(cell_index(&edges, 25.0), None, "right edge is outside");
        assert_eq!(cell_index(&edges, -1.0), None);
    }

    #[test]
    fn table_cells_map_to_trimmed_source_ranges() {
        let src = "| a | **Thai ไทย** | c |\n| :-- | --: | :-: |\n|x|y|\n";
        let (m, blocks, _) = lines_of(src);
        let block = blocks.iter().find(|b| b.kind == BlockKind::Table).unwrap();
        let t = parse_table(src, &m.lines[block.lines.clone()]);
        assert_eq!(t.aligns, vec![Align::Left, Align::Right, Align::Center]);
        assert_eq!(t.rows.len(), 2, "header and one body row");
        assert_eq!(&src[t.rows[0][1].clone()], "**Thai ไทย**");
        assert_eq!(
            &src[t.rows[1][2].clone()],
            "",
            "short row is padded with an empty cell"
        );
        assert_eq!(&src[t.rows[1][0].clone()], "x");
        assert_eq!(cell_for(&t, t.rows[0][1].start), Some((0, 1)));
        assert_eq!(cell_for(&t, t.rows[1][1].start + 1), Some((1, 1)));
    }

    #[test]
    fn table_commands_produce_the_expected_source() {
        let src = "| a | b |\n| - | - |\n| 1 | 2 |\n";
        let (m, blocks, _) = lines_of(src);
        let block = blocks.iter().find(|b| b.kind == BlockKind::Table).unwrap();
        let t = parse_table(src, &m.lines[block.lines.clone()]);
        let e = table_op_edit(src, &t, TableOp::AddRow).unwrap();
        let out = e.apply(src);
        assert_eq!(out.lines().count(), 4, "{out:?}");
        let e = table_op_edit(src, &t, TableOp::DelRow(1)).unwrap();
        assert_eq!(e.apply(src).lines().count(), 2);
        assert!(
            table_op_edit(src, &t, TableOp::DelRow(0)).is_none(),
            "header is not a body row"
        );
        let e = table_op_edit(src, &t, TableOp::DelCol(1)).unwrap();
        let out = e.apply(src);
        assert!(
            out.lines().all(|l| l.matches('|').count() == 2),
            "one column left: {out:?}"
        );
        assert!(out.starts_with("| a"), "{out:?}");
        let e = table_op_edit(src, &t, TableOp::AddCol).unwrap();
        assert_eq!(e.apply(src).lines().next().unwrap().matches('|').count(), 4);
    }

    #[test]
    fn table_op_align_insert_and_move_commands() {
        let src = "| a | b |\n| - | - |\n| 1 | 2 |\n| 3 | 4 |\n";
        let (m, blocks, _) = lines_of(src);
        let block = blocks.iter().find(|b| b.kind == BlockKind::Table).unwrap();
        let t = parse_table(src, &m.lines[block.lines.clone()]);

        // Align
        let aligned = table_op_edit(src, &t, TableOp::Align(1, Align::Right))
            .unwrap()
            .apply(src);
        assert!(
            aligned.lines().nth(1).unwrap().ends_with(": |"),
            "{aligned}"
        );
        assert!(table_op_edit(src, &t, TableOp::Align(5, Align::Left)).is_none());

        // InsertRow above/below
        assert!(table_op_edit(src, &t, TableOp::InsertRow { r: 0, below: false }).is_none());
        let above = table_op_edit(src, &t, TableOp::InsertRow { r: 1, below: false })
            .unwrap()
            .apply(src);
        assert_eq!(above.lines().count(), 5);
        assert!(above
            .lines()
            .nth(2)
            .unwrap()
            .replace('|', "")
            .trim()
            .is_empty());
        let below = table_op_edit(src, &t, TableOp::InsertRow { r: 0, below: true })
            .unwrap()
            .apply(src);
        assert_eq!(below.lines().count(), 5);
        assert!(below
            .lines()
            .nth(2)
            .unwrap()
            .replace('|', "")
            .trim()
            .is_empty());

        // InsertCol left/right
        let left = table_op_edit(src, &t, TableOp::InsertCol { c: 0, right: false })
            .unwrap()
            .apply(src);
        assert!(left.starts_with("|     | a"), "{left}");
        let right = table_op_edit(src, &t, TableOp::InsertCol { c: 0, right: true })
            .unwrap()
            .apply(src);
        assert!(right.starts_with("| a   |     | b"), "{right}");

        // MoveRow
        assert!(table_op_edit(src, &t, TableOp::MoveRow(0, 1)).is_none());
        assert!(table_op_edit(src, &t, TableOp::MoveRow(1, -1)).is_none());
        assert!(table_op_edit(src, &t, TableOp::MoveRow(2, 1)).is_none());
        let moved_row = table_op_edit(src, &t, TableOp::MoveRow(1, 1))
            .unwrap()
            .apply(src);
        assert!(
            moved_row.lines().nth(2).unwrap().contains('3'),
            "{moved_row}"
        );
        assert!(
            moved_row.lines().nth(3).unwrap().contains('1'),
            "{moved_row}"
        );

        // MoveCol
        assert!(table_op_edit(src, &t, TableOp::MoveCol(0, -1)).is_none());
        assert!(table_op_edit(src, &t, TableOp::MoveCol(1, 1)).is_none());
        let moved_col = table_op_edit(src, &t, TableOp::MoveCol(0, 1))
            .unwrap()
            .apply(src);
        assert!(moved_col.starts_with("| b   | a"), "{moved_col}");
    }

    #[test]
    fn widget_spans_follow_block_kinds_and_the_chart_flag() {
        set_mermaid_enabled(true);
        set_katex_enabled(true);
        let src = "text\n\n| a |\n| - |\n| 1 |\n\n```chart\n{}\n```\n\n```mermaid\nflowchart\n```\n\n```latex\ne=1\n```\n\n```math\nx=1\n```\n\n```tex\ny=1\n```\n\n```rust\nfn x() {}\n```\n\n![pic](a.png)\n";
        let (m, blocks, block_of) = lines_of(src);
        let at_line = |needle: &str| {
            m.lines
                .iter()
                .position(|l| src[l.range.clone()].starts_with(needle))
                .unwrap()
        };
        let table = widget_span(&m, &blocks, &block_of, src, true, at_line("| a |"));
        assert_eq!(table.map(|(_, k)| k), Some(WidgetKind::Table));
        let chart_on = widget_span(&m, &blocks, &block_of, src, true, at_line("```chart"));
        assert_eq!(chart_on.map(|(_, k)| k), Some(WidgetKind::Chart));
        let chart_off = widget_span(&m, &blocks, &block_of, src, false, at_line("```chart"));
        assert!(
            chart_off.is_none(),
            "chart fence is a plain code block without the extension"
        );

        // Mermaid enabled vs disabled
        set_mermaid_enabled(true);
        let mermaid = widget_span(&m, &blocks, &block_of, src, false, at_line("flowchart") - 1);
        assert_eq!(
            mermaid.map(|(r, k)| (r.len(), k)),
            Some((3, WidgetKind::Mermaid))
        );
        set_mermaid_enabled(false);
        assert!(
            widget_span(&m, &blocks, &block_of, src, false, at_line("flowchart") - 1).is_none()
        );
        set_mermaid_enabled(true);

        // Math variants enabled vs disabled
        set_katex_enabled(true);
        let latex = widget_span(&m, &blocks, &block_of, src, false, at_line("```latex"));
        assert_eq!(
            latex.map(|(r, k)| (r.len(), k)),
            Some((3, WidgetKind::Math))
        );
        let math = widget_span(&m, &blocks, &block_of, src, false, at_line("```math"));
        assert_eq!(math.map(|(r, k)| (r.len(), k)), Some((3, WidgetKind::Math)));
        let tex = widget_span(&m, &blocks, &block_of, src, false, at_line("```tex"));
        assert_eq!(tex.map(|(r, k)| (r.len(), k)), Some((3, WidgetKind::Math)));
        set_katex_enabled(false);
        assert!(widget_span(&m, &blocks, &block_of, src, false, at_line("```latex")).is_none());
        assert!(widget_span(&m, &blocks, &block_of, src, false, at_line("```math")).is_none());
        assert!(widget_span(&m, &blocks, &block_of, src, false, at_line("```tex")).is_none());
        set_katex_enabled(true);

        assert!(widget_span(&m, &blocks, &block_of, src, true, at_line("fn x")).is_none());
        let img = widget_span(&m, &blocks, &block_of, src, true, at_line("![pic]"));
        assert_eq!(
            img,
            Some((at_line("![pic]")..at_line("![pic]") + 1, WidgetKind::Image))
        );
    }

    #[test]
    fn labels_are_not_stale() {
        assert_eq!(MERMAID_LABEL, "Mermaid Diagram");
        assert_eq!(MATH_LABEL, "LaTeX Math");
    }

    #[test]
    fn image_lines_need_nothing_but_the_image() {
        let src = "![alt text](img/a.png)\n![x](b.png) trailing\nsee ![x](b.png)\n![](c.png)";
        let m = parse(src);
        assert_eq!(
            image_line(src, &m.lines[0]),
            Some(("alt text".to_string(), "img/a.png".to_string()))
        );
        assert_eq!(image_line(src, &m.lines[1]), None, "text after the image");
        assert_eq!(image_line(src, &m.lines[2]), None, "text before the image");
        assert_eq!(
            image_line(src, &m.lines[3]),
            Some((String::new(), "c.png".to_string()))
        );
    }

    #[test]
    fn image_size_keeps_aspect_and_fits_the_column() {
        assert_eq!(image_size((800.0, 400.0), 760.0), (760.0, 380.0));
        assert_eq!(
            image_size((100.0, 50.0), 760.0),
            (100.0, 50.0),
            "no upscaling"
        );
        let (w, h) = image_size((400.0, 2000.0), 760.0);
        assert_eq!(h, IMG_MAX_H);
        assert!((w - 112.0).abs() < 1e-3);
    }

    #[test]
    fn image_display_size_honors_explicit_width_and_skips_max_h_cap() {
        use crate::rich_images::ImageSizeSpec;
        // Tall image without explicit size hits IMG_MAX_H; with |400 it keeps natural height.
        assert_eq!(
            image_display_size(
                Some((400.0, 2000.0)),
                Some(ImageSizeSpec {
                    width: 400,
                    height: None
                }),
                None,
                760.0
            ),
            (400.0, 2000.0)
        );
        // Explicit width scales proportionally and caps to col_w.
        assert_eq!(
            image_display_size(
                Some((100.0, 50.0)),
                Some(ImageSizeSpec {
                    width: 300,
                    height: None
                }),
                None,
                760.0
            ),
            (300.0, 150.0)
        );
        assert_eq!(
            image_display_size(
                Some((800.0, 400.0)),
                Some(ImageSizeSpec {
                    width: 900,
                    height: None
                }),
                None,
                760.0
            ),
            (760.0, 380.0)
        );
        // Live drag override keeps aspect ratio and clamps to [32, col_w].
        assert_eq!(
            image_display_size(Some((800.0, 400.0)), None, Some(10.0), 760.0),
            (32.0, 16.0)
        );
    }

    #[test]
    fn resolve_image_decodes_percent_escapes_and_file_urls() {
        let dir =
            std::env::temp_dir().join(format!("zyplus-resolve-img-test-{}", std::process::id()));
        let assets = dir.join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        let pic = assets.join("my pic (1)#2.png");
        std::fs::write(&pic, b"PNG").unwrap();
        let doc = dir.join("note.md");
        std::fs::write(&doc, "").unwrap();

        assert_eq!(
            resolve_image("assets/my%20pic%20%281%29%232.png", Some(&doc)),
            Some(ImageSource::File(pic.clone()))
        );
        assert_eq!(
            resolve_image("assets/my%20pic%20%281%29%232.png?v=1#top", Some(&doc)),
            Some(ImageSource::File(pic.clone()))
        );
        let file_url = format!(
            "file://{}",
            pic.to_string_lossy()
                .replace(' ', "%20")
                .replace('#', "%23")
        );
        assert_eq!(resolve_image(&file_url, None), Some(ImageSource::File(pic)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_and_missing_images_resolve_as_expected() {
        assert_eq!(
            resolve_image("https://x.test/a.png", None),
            Some(ImageSource::Url("https://x.test/a.png".to_string()))
        );
        assert_eq!(resolve_image("data:image/png;base64,AAAA", None), None);
        assert_eq!(
            resolve_image(
                "missing-file-zyplus.png",
                Some(Path::new("/nonexistent/dir/doc.md"))
            ),
            None
        );
        assert_eq!(
            resolve_image("a.png", None),
            None,
            "no file path: nothing to resolve against"
        );
    }

    #[test]
    fn a_block_is_drawn_as_a_widget_only_while_the_caret_is_away() {
        let src = "para\n\n| a |\n| - |\n";
        let m = parse(src);
        let h = m
            .lines
            .iter()
            .position(|l| l.kind == LineKind::TableHeader)
            .unwrap();
        let (first, last) = (m.lines[h].range.start, m.lines[h + 1].range.end);
        let rendered = |sel: Range<usize>| !touches(&sel, &(first..last));
        assert!(rendered(0..0), "caret in the paragraph above");
        assert!(!rendered(first..first), "caret at the table's first cell");
        assert!(!rendered(last..last), "caret at the end of the table");
        assert!(
            !rendered(first - 2..first + 1),
            "a selection reaching into the table"
        );
        assert!(
            rendered(last + 1..last + 1),
            "caret on the line after the table"
        );
    }

    #[test]
    fn copy_fence_text_is_the_code_without_fences() {
        let src = "```rust\nfn a() {}\n\n  b\n```";
        let m = parse(src);
        let text = fence_text(src, &m.lines, 0..m.lines.len());
        assert_eq!(text, "fn a() {}\n\n  b");
    }
}
