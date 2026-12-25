//! Image paste, drag-and-drop, and resize support for the rich editor.
//!
//! Files written by clipboard paste or external file drop are persisted to disk
//! (under `<doc folder>/<image_dir>`, defaulting to [`DEFAULT_IMAGE_DIR`])
//! **before** the markdown edit is applied. Undoing the edit removes the
//! markdown `![alt](url)` link in one undo step, and intentionally does **not**
//! delete the image file from disk.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    fill, point, px, quad, size, transparent_black, BorderStyle, Bounds, ClipboardEntry,
    ClipboardItem, Context, ExternalPaths, ImageFormat, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, Window,
};

use crate::rich_blocks::{self, Body};
use crate::rich_editor::Rect;
use crate::rich_model::{self, BlockKind, InlineKind, Line, LineKind, Model};
use crate::rich_ops::{self, Edit};
use crate::theme::Theme;
use crate::tree;

/// Default sub-directory relative to the active markdown file where pasted or
/// dropped images are saved.
pub const DEFAULT_IMAGE_DIR: &str = "assets";

/// Minimum resized image width in logical px.
pub const MIN_IMAGE_WIDTH: f32 = 32.0;

/// Square size of the bottom-right resize handle in logical px.
pub const RESIZE_HANDLE_SIZE: f32 = 20.0;

const HANDLE_INSET: f32 = 6.0;

/// Message shown when pasting or dropping images into an unsaved document.
pub const UNSAVED_IMAGE_NOTICE: &str = "Save the file first to paste images";

const SUPPORTED_IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "tiff", "tif",
];

// ---------------------------------------------------------------- alt sizing

/// Parsed Obsidian-style trailing size suffix (`|W` or `|WxH`) on image alt text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageSizeSpec {
    pub width: u32,
    pub height: Option<u32>,
}

/// Parses a trailing `|W` or `|WxH` (digits only, positive) from `alt`.
///
/// Returns `(display_alt, Some(spec))` when valid, or `(alt, None)` when the
/// suffix is missing or malformed. Earlier `|` characters in `alt` are kept.
pub fn parse_image_alt(alt: &str) -> (&str, Option<ImageSizeSpec>) {
    let Some((head, tail)) = alt.rsplit_once('|') else {
        return (alt, None);
    };
    let spec = if let Some((w_str, h_str)) = tail.split_once('x') {
        match (parse_pos_digits(w_str), parse_pos_digits(h_str)) {
            (Some(w), Some(h)) => Some(ImageSizeSpec {
                width: w,
                height: Some(h),
            }),
            _ => None,
        }
    } else {
        parse_pos_digits(tail).map(|w| ImageSizeSpec {
            width: w,
            height: None,
        })
    };
    match spec {
        Some(s) => (head, Some(s)),
        None => (alt, None),
    }
}

fn parse_pos_digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = s.parse::<u32>().ok()?;
    (val > 0).then_some(val)
}

/// Formats `clean_alt` with an optional `|W` suffix.
pub fn format_image_alt(clean_alt: &str, width: Option<u32>) -> String {
    match width {
        Some(w) => format!("{clean_alt}|{w}"),
        None => clean_alt.to_string(),
    }
}

/// Produces a single-step [`Edit`] setting or removing (`width = None`) the
/// `|W` suffix on the image line `line`.
pub fn set_image_width_edit(
    content: &str,
    line: &Line,
    width: Option<u32>,
    caret: usize,
) -> Option<Edit> {
    if line.kind != LineKind::Paragraph || rich_blocks::image_line(content, line).is_none() {
        return None;
    }
    let inl = line.inlines.first()?;
    if !matches!(inl.kind, InlineKind::Image { .. }) {
        return None;
    }
    let alt_range = inl.open.end..inl.close.start;
    let raw_alt = content.get(alt_range.clone())?;
    let (clean_alt, _) = parse_image_alt(raw_alt);
    let new_alt = format_image_alt(clean_alt, width);
    if new_alt == raw_alt {
        return None;
    }
    let delta = new_alt.len() as isize - raw_alt.len() as isize;
    let new_caret = if caret >= alt_range.end {
        (caret as isize + delta).max(0) as usize
    } else if caret > alt_range.start {
        alt_range.start + new_alt.len()
    } else {
        caret
    };
    let max_len = content.len() - raw_alt.len() + new_alt.len();
    let clamped = new_caret.min(max_len);
    Some(Edit {
        range: alt_range,
        insert: new_alt,
        selection: clamped..clamped,
    })
}

/// Finds the best image line for headless `image-width` commands: the caret's
/// line, the line immediately above a trailing blank line, or the first image in
/// the document.
pub fn find_target_image_line(content: &str, model: &Model, caret: usize) -> Option<usize> {
    let is_img = |idx: usize| -> bool {
        model.lines.get(idx).is_some_and(|l| {
            l.kind == LineKind::Paragraph && rich_blocks::image_line(content, l).is_some()
        })
    };
    let cur = model.line_index_at(caret);
    if is_img(cur) {
        return Some(cur);
    }
    if cur > 0 && is_img(cur - 1) {
        return Some(cur - 1);
    }
    if cur > 1
        && model
            .lines
            .get(cur - 1)
            .is_some_and(|l| l.kind == LineKind::Blank)
        && is_img(cur - 2)
    {
        return Some(cur - 2);
    }
    (0..model.lines.len()).find(|&i| is_img(i))
}

// ---------------------------------------------------------------- pure block insertion

fn norm(text: &str, sel: Range<usize>) -> (usize, usize) {
    let mut a = sel.start.min(sel.end).min(text.len());
    let mut b = sel.start.max(sel.end).min(text.len());
    while !text.is_char_boundary(a) {
        a -= 1;
    }
    while !text.is_char_boundary(b) {
        b -= 1;
    }
    (a, b)
}

fn minimal_edit(old: &str, new: String, caret: usize) -> Edit {
    let a = old.as_bytes();
    let b = new.as_bytes();
    let mut pre = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(pre) || !new.is_char_boundary(pre) {
        pre -= 1;
    }
    let max_suf = a.len().min(b.len()) - pre;
    let mut suf = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suf)
        .take_while(|(x, y)| x == y)
        .count();
    while !old.is_char_boundary(a.len() - suf) || !new.is_char_boundary(b.len() - suf) {
        suf -= 1;
    }
    let mut c = caret.min(new.len());
    while !new.is_char_boundary(c) {
        c -= 1;
    }
    Edit {
        range: pre..a.len() - suf,
        insert: new[pre..b.len() - suf].to_string(),
        selection: c..c,
    }
}

/// If `offset` lies inside a list item, blockquote, callout, code block, or
/// table, returns the byte offset right after the end of that block so a new
/// image paragraph is inserted after the block instead of splitting it.
fn container_block_end(text: &str, offset: usize) -> Option<usize> {
    let model = rich_model::parse(text);
    if model.lines.is_empty() {
        return None;
    }
    let line_idx = model.line_index_at(offset);
    let blocks = model.blocks();
    let block = blocks.iter().find(|b| b.lines.contains(&line_idx))?;

    let prefix = rich_ops::line_prefix(text, model.lines[line_idx].range.start);
    if prefix.quote_depth > 0 {
        let mut end_line = block.lines.end - 1;
        while end_line + 1 < model.lines.len() {
            let next_start = model.lines[end_line + 1].range.start;
            if rich_ops::line_prefix(text, next_start).quote_depth > 0 {
                end_line += 1;
            } else {
                break;
            }
        }
        return Some(model.lines[end_line].range.end);
    }

    match &block.kind {
        BlockKind::Quote
        | BlockKind::Callout(_)
        | BlockKind::CodeBlock { .. }
        | BlockKind::Table => Some(model.lines[block.lines.end - 1].range.end),
        BlockKind::ListItem => {
            let base_indent = match model.lines[block.lines.start].kind {
                LineKind::ListItem { indent, .. } => indent,
                LineKind::ListContinuation { indent } => indent,
                _ => 0,
            };
            let mut end_line = block.lines.end - 1;
            while end_line + 1 < model.lines.len() {
                match model.lines[end_line + 1].kind {
                    LineKind::ListItem { indent, .. } | LineKind::ListContinuation { indent }
                        if indent > base_indent =>
                    {
                        end_line += 1;
                    }
                    _ => break,
                }
            }
            Some(model.lines[end_line].range.end)
        }
        _ => None,
    }
}

/// Pure block insertion of one or more `![alt](url)` paragraphs at `sel`.
///
/// Ensures a blank line before and after the inserted paragraph(s), escapes list
/// items and blockquotes by inserting after the block, replaces any non-empty
/// selection, and places the caret on the line immediately after the last image
/// so the widget renders immediately in one undo step.
pub fn insert_image_blocks_edit(text: &str, sel: Range<usize>, links: &[(&str, &str)]) -> Edit {
    let (s, e) = norm(text, sel);
    if links.is_empty() {
        return Edit {
            range: s..s,
            insert: String::new(),
            selection: s..s,
        };
    }

    let mut body = String::new();
    for (i, (alt, url)) in links.iter().enumerate() {
        if i > 0 {
            body.push_str("\n\n");
        }
        body.push_str(&format!("![{alt}]({url})"));
    }

    // If a selection is active, delete it first; if the remaining insertion
    // point sits inside a list item or blockquote, move after that block.
    let (base, insert_at) = if s == e {
        let pos = container_block_end(text, s).unwrap_or(s);
        (text.to_string(), pos)
    } else {
        let mut deleted = String::with_capacity(text.len() - (e - s));
        deleted.push_str(&text[..s]);
        deleted.push_str(&text[e..]);
        let pos = container_block_end(&deleted, s).unwrap_or(s);
        (deleted, pos)
    };

    let edit = rich_ops::block_edit(&base, insert_at, insert_at, &body, body.len() + 1);
    let new_text = edit.apply(&base);
    minimal_edit(text, new_text, edit.selection.start)
}

/// Convenience wrapper for inserting a single `![alt](url)` paragraph.
pub fn insert_image_edit(text: &str, sel: Range<usize>, alt: &str, url: &str) -> Edit {
    insert_image_blocks_edit(text, sel, &[(alt, url)])
}

// ---------------------------------------------------------------- path, encoding, and disk IO

/// File extension (without leading dot) for a GPUI clipboard [`ImageFormat`].
pub fn image_ext(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    }
}

/// Maps a file extension (case-insensitive) to [`ImageFormat`].
pub fn image_format_from_ext(ext: &str) -> Option<ImageFormat> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::Webp),
        "gif" => Some(ImageFormat::Gif),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        "tiff" | "tif" => Some(ImageFormat::Tiff),
        _ => None,
    }
}

/// Whether `path` points to an existing regular file with a supported image extension.
pub fn is_supported_image_path(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SUPPORTED_IMAGE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Percent-encodes a relative path for use inside markdown `![alt](url)`.
///
/// Path separators become `/`; every byte in a segment other than RFC 3986
/// unreserved characters (`A-Za-z0-9-_.~`) is encoded as `%XX`.
pub fn percent_encode_path(rel: &Path) -> String {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => parts.push(percent_encode_segment(&s.to_string_lossy())),
            Component::ParentDir => parts.push("..".to_string()),
            Component::CurDir => parts.push(".".to_string()),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    parts.join("/")
}

fn percent_encode_segment(seg: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

const RESERVED_ON_WINDOWS: [&str; 9] = [
    "con", "prn", "aux", "nul", "com1", "lpt1", "com2", "lpt2", "com3",
];

/// Sanitizes an external image filename for cross-platform storage under `assets/`.
/// Keeps spaces and non-ASCII UTF-8 (which are percent-encoded in markdown URLs)
/// while replacing forbidden filesystem characters and Windows-reserved names.
pub fn sanitize_image_filename(name: &str) -> (String, String) {
    let p = Path::new(name);
    let raw_ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let raw_stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);

    let mut stem: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    stem = stem.trim().trim_end_matches(['.', ' ']).to_string();
    if stem.is_empty() || stem == "." || stem == ".." {
        stem = "image".to_string();
    }
    let lower = stem.to_ascii_lowercase();
    let is_reserved = RESERVED_ON_WINDOWS.contains(&lower.as_str())
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.as_bytes()[3].is_ascii_digit()
            && lower.as_bytes()[3] != b'0');
    if is_reserved {
        stem = format!("image-{stem}");
    }

    let ext: String = raw_ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();

    // Enforce 255-byte cross-platform filename limit.
    let suffix_len = if ext.is_empty() { 0 } else { 1 + ext.len() };
    let max_stem_bytes = 255usize.saturating_sub(suffix_len + 12);
    while stem.len() > max_stem_bytes {
        stem.pop();
    }
    if stem.is_empty() {
        stem = "image".to_string();
    }
    (stem, ext)
}

/// Returns a non-colliding file path in `dir`, appending `-1`, `-2`, … when needed.
pub fn unique_dest_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let make_name = |suffix: Option<u32>| -> String {
        let base = match suffix {
            Some(n) => format!("{stem}-{n}"),
            None => stem.to_string(),
        };
        if ext.is_empty() {
            base
        } else {
            format!("{base}.{ext}")
        }
    };

    let first = dir.join(make_name(None));
    if !first.exists() {
        return first;
    }
    let mut n = 1u32;
    loop {
        let cand = dir.join(make_name(Some(n)));
        if !cand.exists() {
            return cand;
        }
        n += 1;
    }
}

/// Converts Unix epoch seconds to `YYYYMMDD-HHMMSS` (UTC) using Howard
/// Hinnant's proleptic Gregorian civil-from-days formula.
pub fn format_timestamp_yyyymmdd_hhmmss(secs: u64) -> String {
    let secs = secs as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{year:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn now_image_stem() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("image-{}", format_timestamp_yyyymmdd_hhmmss(secs))
}

/// Writes raw clipboard image bytes as-is via [`tree::write_atomic`] into
/// `<doc_dir>/<image_dir>/image-YYYYMMDD-HHMMSS[-N].<ext>` and returns the
/// percent-encoded relative URL.
///
/// Note: bytes are written before the markdown edit; undoing the edit removes
/// only the markdown link and does not delete this file.
pub fn save_pasted_image(
    bytes: &[u8],
    format: ImageFormat,
    doc_path: &Path,
    image_dir: &str,
) -> Result<String, String> {
    let doc_dir = doc_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "Document has no parent folder".to_string())?;
    let target_dir = doc_dir.join(image_dir);
    std::fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Could not create {}: {e}", target_dir.display()))?;
    let stem = now_image_stem();
    let ext = image_ext(format);
    let dest = unique_dest_path(&target_dir, &stem, ext);
    tree::write_atomic(&dest, bytes)
        .map_err(|e| format!("Could not save image {}: {e}", dest.display()))?;
    let file_name = dest
        .file_name()
        .ok_or_else(|| "Invalid destination image name".to_string())?;
    let rel = Path::new(image_dir).join(file_name);
    Ok(percent_encode_path(&rel))
}

/// Prepares a dropped image file for `doc_path`: if `src` is already inside the
/// document's folder tree, returns its relative percent-encoded path without
/// copying. Otherwise copies it into `<doc_dir>/<image_dir>` with a sanitized,
/// collision-safe filename and returns the percent-encoded relative URL.
///
/// Note: copied files are written before the markdown edit; undoing the edit
/// removes only the markdown link and does not delete the copied file.
pub fn prepare_dropped_image(
    src: &Path,
    doc_path: &Path,
    image_dir: &str,
) -> Result<String, String> {
    let doc_dir = doc_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "Document has no parent folder".to_string())?;

    if let Some(rel) = relative_if_inside(src, doc_dir) {
        return Ok(percent_encode_path(&rel));
    }

    let target_dir = doc_dir.join(image_dir);
    std::fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Could not create {}: {e}", target_dir.display()))?;
    let raw_name = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image.png");
    let (stem, ext) = sanitize_image_filename(raw_name);
    let dest = unique_dest_path(&target_dir, &stem, &ext);
    let bytes = std::fs::read(src).map_err(|e| format!("Could not read {}: {e}", src.display()))?;
    tree::write_atomic(&dest, &bytes)
        .map_err(|e| format!("Could not save image {}: {e}", dest.display()))?;
    let file_name = dest
        .file_name()
        .ok_or_else(|| "Invalid destination image name".to_string())?;
    let rel = Path::new(image_dir).join(file_name);
    Ok(percent_encode_path(&rel))
}

fn relative_if_inside(src: &Path, doc_dir: &Path) -> Option<PathBuf> {
    if let (Ok(c_src), Ok(c_dir)) = (std::fs::canonicalize(src), std::fs::canonicalize(doc_dir)) {
        if let Ok(rel) = c_src.strip_prefix(&c_dir) {
            return Some(rel.to_path_buf());
        }
    }
    src.strip_prefix(doc_dir).ok().map(Path::to_path_buf)
}

// ---------------------------------------------------------------- resize drag & handle

/// Live drag state while resizing an image widget from its bottom-right handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageResizeDrag {
    pub line: usize,
    pub start_x: f32,
    pub start_w: f32,
    pub max_w: f32,
    pub current_w: f32,
}

/// Bottom-right corner drag handle rect inside an image's `img_rect`.
pub fn resize_handle_rect(img_rect: Rect) -> Rect {
    let size = RESIZE_HANDLE_SIZE
        .min(img_rect.w.max(8.0))
        .min(img_rect.h.max(8.0));
    let x = (img_rect.x + img_rect.w - size - HANDLE_INSET).max(img_rect.x);
    let y = (img_rect.y + img_rect.h - size - HANDLE_INSET).max(img_rect.y);
    Rect {
        x,
        y,
        w: size,
        h: size,
    }
}

/// Paints the bottom-right corner resize handle over an image widget.
pub fn paint_resize_handle(
    handle: Rect,
    dragging: bool,
    bounds: Bounds<Pixels>,
    t: &Theme,
    window: &mut Window,
) {
    let r = Bounds::new(
        point(bounds.left() + px(handle.x), bounds.top() + px(handle.y)),
        size(px(handle.w), px(handle.h)),
    );
    let border = if dragging { t.accent } else { t.border };
    window.paint_quad(quad(
        r,
        px(4.0),
        t.surface,
        px(1.0),
        border,
        BorderStyle::default(),
    ));
    let grip_color = if dragging { t.accent } else { t.muted };
    // Two diagonal resize grip ticks inside the bottom-right of the handle.
    for (offset, len) in [(4.0f32, 8.0f32), (8.0, 4.0)] {
        let steps = 4usize;
        for i in 0..steps {
            let f = i as f32 / (steps - 1).max(1) as f32;
            let gx = handle.x + handle.w - 4.0 - len + f * len;
            let gy = handle.y + handle.h - 4.0 - f * len + (offset - 4.0) * 0.5;
            if gx >= handle.x + 2.0 && gy >= handle.y + 2.0 && gy <= handle.y + handle.h - 3.0 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.left() + px(gx), bounds.top() + px(gy)),
                        size(px(1.5), px(1.5)),
                    ),
                    grip_color,
                ));
            }
        }
    }
    let _ = transparent_black();
}

// ---------------------------------------------------------------- RichEditor hooks

impl crate::rich_editor::RichEditor {
    pub(crate) fn notify_notice(&self, msg: &str, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_notice {
            cb(msg, cx);
        }
    }

    /// Single-line hook called from the top of `act_paste`.
    /// Returns `true` when the clipboard held an image (with no non-empty text
    /// entry) so the caller stops without pasting text.
    pub(crate) fn try_paste_image(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        self.try_paste_clipboard_image(&item, cx)
    }

    /// Pastes the first image entry of `item` when `item` carries no non-empty
    /// text entry. Returns `true` if `item` was handled as an image (including
    /// when blocked by an unsaved document).
    pub(crate) fn try_paste_clipboard_image(
        &mut self,
        item: &ClipboardItem,
        cx: &mut Context<Self>,
    ) -> bool {
        if item.text().is_some_and(|t| !t.is_empty()) {
            return false;
        }
        let Some(img) = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(img) => Some(img),
            ClipboardEntry::String(_) | ClipboardEntry::ExternalPaths(_) => None,
        }) else {
            return false;
        };
        let Some(doc_path) = self.widgets.file_path.clone() else {
            self.notify_notice(UNSAVED_IMAGE_NOTICE, cx);
            return true;
        };
        match save_pasted_image(&img.bytes, img.format, &doc_path, DEFAULT_IMAGE_DIR) {
            Ok(url) => {
                let edit = insert_image_edit(&self.content, self.selection.clone(), "image", &url);
                self.apply_edit(edit, cx);
            }
            Err(err) => self.notify_notice(&err, cx),
        }
        true
    }

    /// GPUI `on_drop::<ExternalPaths>` listener on the editor element.
    pub(crate) fn on_drop_external(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_image_files(paths.paths(), Some(window.mouse_position()), cx);
    }

    /// Drops external paths at `drop_pos` (using the editor's point-to-offset
    /// hit test when `Some`, or the current caret when `None`).
    pub(crate) fn drop_image_files(
        &mut self,
        paths: &[PathBuf],
        drop_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let images: Vec<&PathBuf> = paths
            .iter()
            .filter(|p| is_supported_image_path(p))
            .collect();
        if images.is_empty() {
            return;
        }
        let Some(doc_path) = self.widgets.file_path.clone() else {
            self.notify_notice(UNSAVED_IMAGE_NOTICE, cx);
            return;
        };
        let insert_at = match drop_pos {
            Some(pos) if self.local(pos).is_some() => self.hit(pos).0,
            _ => self.cursor(),
        };
        let mut urls = Vec::with_capacity(images.len());
        for src in images {
            match prepare_dropped_image(src, &doc_path, DEFAULT_IMAGE_DIR) {
                Ok(url) => urls.push(url),
                Err(err) => {
                    self.notify_notice(&err, cx);
                    return;
                }
            }
        }
        let pairs: Vec<(&str, &str)> = urls.iter().map(|u| ("image", u.as_str())).collect();
        let edit = insert_image_blocks_edit(&self.content, insert_at..insert_at, &pairs);
        self.apply_edit(edit, cx);
    }

    fn image_resize_target_at(&self, position: Point<Pixels>) -> Option<(usize, Rect, f32)> {
        let (x, y) = self.local(position)?;
        self.last_rows.iter().find_map(|row| {
            let w = row.widget.as_ref()?;
            let Body::Image {
                rect,
                handle: Some(h),
                ..
            } = &w.body
            else {
                return None;
            };
            h.contains(x, y).then_some((w.lines.start, *rect, w.rect.w))
        })
    }

    /// Handles mouse-down on an image widget's bottom-right resize handle:
    /// double-click resets the `|W` suffix, single-click begins a live drag.
    pub(crate) fn image_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((line, img_rect, col_w)) = self.image_resize_target_at(event.position) else {
            return false;
        };
        if event.click_count >= 2 {
            self.widgets.image_resize = None;
            self.hover_resize_handle = false;
            if let Some(model_line) = self.model.lines.get(line).cloned() {
                if let Some(edit) =
                    set_image_width_edit(&self.content, &model_line, None, self.cursor())
                {
                    self.apply_edit(edit, cx);
                }
            }
            return true;
        }
        let Some((x, _)) = self.local(event.position) else {
            return false;
        };
        let max_w = col_w.max(MIN_IMAGE_WIDTH);
        self.widgets.image_resize = Some(ImageResizeDrag {
            line,
            start_x: x,
            start_w: img_rect.w,
            max_w,
            current_w: img_rect.w.clamp(MIN_IMAGE_WIDTH, max_w),
        });
        self.hover_resize_handle = true;
        cx.notify();
        true
    }

    /// Updates live width during an image resize drag, or updates handle hover
    /// cursor state when not dragging. Returns `true` while actively dragging.
    pub(crate) fn image_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(mut drag) = self.widgets.image_resize {
            if let Some((x, _)) = self.local(event.position) {
                let next_w = (drag.start_w + (x - drag.start_x)).clamp(MIN_IMAGE_WIDTH, drag.max_w);
                if (next_w - drag.current_w).abs() >= 0.25 {
                    drag.current_w = next_w;
                    self.widgets.image_resize = Some(drag);
                    if let Some(slot) = self.layout.heights.get_mut(drag.line) {
                        *slot = None;
                    }
                    cx.notify();
                }
            }
            return true;
        }
        let over_handle = self.image_resize_target_at(event.position).is_some();
        if over_handle != self.hover_resize_handle {
            self.hover_resize_handle = over_handle;
            cx.notify();
        }
        false
    }

    /// Completes an active image resize drag by writing a single-step `|W` edit.
    pub(crate) fn image_mouse_up(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.widgets.image_resize.take() else {
            return false;
        };
        self.hover_resize_handle = false;
        if let Some(slot) = self.layout.heights.get_mut(drag.line) {
            *slot = None;
        }
        if (drag.current_w - drag.start_w).abs() >= 1.0 {
            // The drag is in display px; the `|W` suffix is in document px (zoom 1.0).
            let zoom = self.zoom().max(f32::EPSILON);
            let target_w = (drag.current_w / zoom)
                .round()
                .clamp(MIN_IMAGE_WIDTH, (drag.max_w / zoom).max(MIN_IMAGE_WIDTH))
                as u32;
            if let Some(model_line) = self.model.lines.get(drag.line).cloned() {
                if let Some(edit) =
                    set_image_width_edit(&self.content, &model_line, Some(target_w), self.cursor())
                {
                    self.apply_edit(edit, cx);
                    return true;
                }
            }
        }
        cx.notify();
        true
    }

    /// Headless helper for `rich-action image-width <n|reset>`.
    #[cfg(debug_assertions)]
    pub(crate) fn test_set_image_width(&mut self, arg: &str, cx: &mut Context<Self>) -> bool {
        let width = match arg.trim() {
            "reset" | "auto" => None,
            s => match s.parse::<u32>() {
                Ok(n) if n > 0 => Some(n),
                _ => return false,
            },
        };
        let Some(line_idx) = find_target_image_line(&self.content, &self.model, self.cursor())
        else {
            return false;
        };
        let line = self.model.lines[line_idx].clone();
        if let Some(edit) = set_image_width_edit(&self.content, &line, width, self.cursor()) {
            self.apply_edit(edit, cx);
        }
        true
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn unmark(input: &str) -> (String, Range<usize>) {
        let mut text = String::new();
        let mut s = None;
        let mut e = None;
        for ch in input.chars() {
            match ch {
                '‸' => {
                    s = Some(text.len());
                    e = s;
                }
                '«' => s = Some(text.len()),
                '»' => e = Some(text.len()),
                c => text.push(c),
            }
        }
        let s = s.unwrap_or(0);
        let e = e.unwrap_or(s);
        (text, s.min(e)..s.max(e))
    }

    fn mark(text: &str, sel: Range<usize>) -> String {
        let mut out = String::new();
        out.push_str(&text[..sel.start]);
        if sel.start == sel.end {
            out.push('‸');
        } else {
            out.push('«');
            out.push_str(&text[sel.start..sel.end]);
            out.push('»');
        }
        out.push_str(&text[sel.end..]);
        out
    }

    fn check_insert(input: &str, expect: &str) {
        let (t, sel) = unmark(input);
        let edit = insert_image_edit(&t, sel, "image", "assets/pic.png");
        let out = edit.apply(&t);
        assert_eq!(
            mark(&out, edit.selection.clone()),
            expect,
            "input {input:?}"
        );
    }

    #[test]
    fn insert_image_in_empty_doc() {
        check_insert("‸", "![image](assets/pic.png)\n‸");
    }

    #[test]
    fn insert_image_at_document_end_with_and_without_newline() {
        check_insert("hello‸", "hello\n\n![image](assets/pic.png)\n‸");
        check_insert("hello\n‸", "hello\n\n![image](assets/pic.png)\n‸");
        check_insert("hello\n\n‸", "hello\n\n![image](assets/pic.png)\n‸");
    }

    #[test]
    fn insert_image_mid_line_and_at_line_start() {
        check_insert(
            "hello ‸world",
            "hello \n\n![image](assets/pic.png)\n‸\nworld",
        );
        check_insert("‸hello", "![image](assets/pic.png)\n‸\nhello");
        check_insert(
            "hello\n‸world",
            "hello\n\n![image](assets/pic.png)\n‸\nworld",
        );
        check_insert(
            "hello\n\n‸world",
            "hello\n\n![image](assets/pic.png)\n‸\nworld",
        );
    }

    #[test]
    fn insert_image_replaces_selection_in_paragraph() {
        check_insert(
            "before «middle» after",
            "before \n\n![image](assets/pic.png)\n‸\n after",
        );
        check_insert("«all»", "![image](assets/pic.png)\n‸");
    }

    #[test]
    fn insert_image_inside_list_item_inserts_after_block() {
        check_insert(
            "- first ‸item\n- second",
            "- first item\n\n![image](assets/pic.png)\n‸\n- second",
        );
        check_insert(
            "- first item\n  cont‸inuation\n- second",
            "- first item\n  continuation\n\n![image](assets/pic.png)\n‸\n- second",
        );
        check_insert(
            "- parent‸\n  - nested\n- sibling",
            "- parent\n  - nested\n\n![image](assets/pic.png)\n‸\n- sibling",
        );
        check_insert("- only item‸", "- only item\n\n![image](assets/pic.png)\n‸");
    }

    #[test]
    fn insert_image_inside_blockquote_inserts_after_block() {
        check_insert(
            "> line 1‸\n> line 2\n\nnext",
            "> line 1\n> line 2\n\n![image](assets/pic.png)\n‸\nnext",
        );
        check_insert(
            "> - quoted ‸item\n> - second",
            "> - quoted item\n> - second\n\n![image](assets/pic.png)\n‸",
        );
        check_insert(
            "> [!NOTE]\n> callout ‸text\n\nafter",
            "> [!NOTE]\n> callout text\n\n![image](assets/pic.png)\n‸\nafter",
        );
        check_insert(
            "> [!NOTE]\n> callout ‸text\nafter",
            "> [!NOTE]\n> callout text\nafter\n\n![image](assets/pic.png)\n‸",
        );
    }

    #[test]
    fn insert_image_replaces_selection_inside_list_item_and_places_after() {
        check_insert(
            "- keep «drop» tail\n- next",
            "- keep  tail\n\n![image](assets/pic.png)\n‸\n- next",
        );
    }

    #[test]
    fn insert_multiple_images_creates_separate_paragraphs() {
        let (t, sel) = unmark("intro‸\noutro");
        let edit = insert_image_blocks_edit(
            &t,
            sel,
            &[("image", "assets/a.png"), ("image", "assets/b.png")],
        );
        let out = edit.apply(&t);
        assert_eq!(
            mark(&out, edit.selection),
            "intro\n\n![image](assets/a.png)\n\n![image](assets/b.png)\n‸\noutro"
        );
    }

    #[test]
    fn parse_image_alt_handles_widths_wxhs_pipes_and_garbage() {
        assert_eq!(
            parse_image_alt("caption|300"),
            (
                "caption",
                Some(ImageSizeSpec {
                    width: 300,
                    height: None
                })
            )
        );
        assert_eq!(
            parse_image_alt("caption|300x200"),
            (
                "caption",
                Some(ImageSizeSpec {
                    width: 300,
                    height: Some(200)
                })
            )
        );
        assert_eq!(
            parse_image_alt("|420"),
            (
                "",
                Some(ImageSizeSpec {
                    width: 420,
                    height: None
                })
            )
        );
        assert_eq!(
            parse_image_alt("a | b | c|250"),
            (
                "a | b | c",
                Some(ImageSizeSpec {
                    width: 250,
                    height: None
                })
            )
        );
        assert_eq!(parse_image_alt("a | b | c"), ("a | b | c", None));
        assert_eq!(parse_image_alt("cap|300px"), ("cap|300px", None));
        assert_eq!(parse_image_alt("cap|300x"), ("cap|300x", None));
        assert_eq!(parse_image_alt("cap|x200"), ("cap|x200", None));
        assert_eq!(parse_image_alt("cap|0"), ("cap|0", None));
        assert_eq!(parse_image_alt("cap|300x0"), ("cap|300x0", None));
        assert_eq!(parse_image_alt("cap|-50"), ("cap|-50", None));
        assert_eq!(parse_image_alt("cap|"), ("cap|", None));
        assert_eq!(parse_image_alt("plain alt"), ("plain alt", None));
    }

    #[test]
    fn set_image_width_edit_updates_replaces_and_resets_suffix() {
        let src = "![a | b|200x100](assets/p.png)\n\n";
        let m = rich_model::parse(src);
        let caret = src.len();
        let e1 = set_image_width_edit(src, &m.lines[0], Some(360), caret).unwrap();
        let s1 = e1.apply(src);
        assert_eq!(s1, "![a | b|360](assets/p.png)\n\n");
        assert_eq!(e1.selection, s1.len()..s1.len());

        let m2 = rich_model::parse(&s1);
        let e2 = set_image_width_edit(&s1, &m2.lines[0], None, s1.len()).unwrap();
        let s2 = e2.apply(&s1);
        assert_eq!(s2, "![a | b](assets/p.png)\n\n");
        assert_eq!(e2.selection, s2.len()..s2.len());
    }

    #[test]
    fn percent_encode_path_encodes_spaces_and_special_chars() {
        assert_eq!(
            percent_encode_path(Path::new("assets/my photo (1)#2?.png")),
            "assets/my%20photo%20%281%29%232%3F.png"
        );
        assert_eq!(
            percent_encode_path(Path::new("sub/100% done.png")),
            "sub/100%25%20done.png"
        );
        assert_eq!(
            percent_encode_path(Path::new("assets/สวัสดี.png")),
            "assets/%E0%B8%AA%E0%B8%A7%E0%B8%B1%E0%B8%AA%E0%B8%94%E0%B8%B5.png"
        );
    }

    #[test]
    fn sanitize_image_filename_handles_invalid_and_reserved_names() {
        assert_eq!(
            sanitize_image_filename("my:bad*file?.PNG"),
            ("my_bad_file_".to_string(), "png".to_string())
        );
        assert_eq!(
            sanitize_image_filename("CON.png"),
            ("image-CON".to_string(), "png".to_string())
        );
        assert_eq!(
            sanitize_image_filename("... .jpg"),
            ("image".to_string(), "jpg".to_string())
        );
    }

    #[test]
    fn timestamp_format_and_collision_safe_paths() {
        assert_eq!(format_timestamp_yyyymmdd_hhmmss(0), "19700101-000000");
        assert_eq!(
            format_timestamp_yyyymmdd_hhmmss(1_714_564_800),
            "20240501-120000"
        );

        let dir = std::env::temp_dir().join(format!("zyplus-rich-img-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let notes_dir = dir.join("notes");
        std::fs::create_dir_all(&notes_dir).unwrap();
        let doc = notes_dir.join("note.md");
        std::fs::write(&doc, "").unwrap();

        // Write external image outside doc folder and copy twice to verify collision suffix -1.
        let ext_dir = dir.join("external");
        std::fs::create_dir_all(&ext_dir).unwrap();
        let src = ext_dir.join("my pic (1).png");
        std::fs::write(&src, b"PNGDATA").unwrap();

        let u1 = prepare_dropped_image(&src, &doc, DEFAULT_IMAGE_DIR).unwrap();
        assert_eq!(u1, "assets/my%20pic%20%281%29.png");
        let u2 = prepare_dropped_image(&src, &doc, DEFAULT_IMAGE_DIR).unwrap();
        assert_eq!(u2, "assets/my%20pic%20%281%29-1.png");

        // File already inside doc folder tree is referenced relatively without copy.
        let inside = notes_dir.join("media").join("diagram #1.png");
        std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
        std::fs::write(&inside, b"PNGDATA").unwrap();
        let u3 = prepare_dropped_image(&inside, &doc, DEFAULT_IMAGE_DIR).unwrap();
        assert_eq!(u3, "media/diagram%20%231.png");
        assert!(!notes_dir.join("assets").join("diagram #1.png").exists());

        // Clipboard paste writes bytes as-is and avoids collisions.
        let p1 =
            save_pasted_image(b"RAWBYTES", ImageFormat::Tiff, &doc, DEFAULT_IMAGE_DIR).unwrap();
        assert!(
            p1.starts_with("assets/image-") && p1.ends_with(".tiff"),
            "{p1}"
        );
        let disk_path = notes_dir.join(&p1);
        assert_eq!(std::fs::read(&disk_path).unwrap(), b"RAWBYTES");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
