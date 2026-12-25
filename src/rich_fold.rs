//! Pure view-only folding model for the rich markdown editor.
//!
//! Computes foldable line ranges for headings and list items from `rich_model`,
//! tracks folded header lines by source start byte offset, and remaps fold
//! state across text edits without touching GPUI types.

use std::collections::BTreeSet;
use std::ops::Range;

use crate::rich_model::{Block, BlockKind, Line, LineKind, Model};

/// Returns the source line range `start..end` hidden when `line` is folded,
/// or `None` if `line` is not foldable.
///
/// - A heading folds from the line after its heading block up to just before
///   the next heading of the same or higher level (or document end), leaving
///   any trailing blank lines visible.
/// - A list item folds its nested items, continuation lines, and indented
///   child blocks, stopping before sibling/ancestor items or outdented content.
/// - Ranges always respect block boundaries and never start or end inside a
///   multi-line widget (tables, fenced code blocks, callouts, quotes, etc.).
pub fn fold_range(
    model: &Model,
    blocks: &[Block],
    block_of: &[usize],
    src: &str,
    line: usize,
) -> Option<Range<usize>> {
    let lines = &model.lines;
    let n = lines.len();
    if line >= n {
        return None;
    }

    match &lines[line].kind {
        LineKind::Heading(level) => {
            let level = *level;
            let start = blocks.get(*block_of.get(line)?)?.lines.end;
            if start >= n {
                return None;
            }
            let mut end = start;
            while end < n {
                if let LineKind::Heading(next_level) = lines[end].kind {
                    if next_level <= level {
                        break;
                    }
                }
                end += 1;
            }
            end = trim_trailing_blanks(lines, start, end);
            end = snap_end_to_block_boundary(lines, blocks, block_of, start, end);
            (end > start).then_some(start..end)
        }
        LineKind::ListItem { indent, .. } => {
            let indent = *indent;
            let item_cols = item_content_cols(src, &lines[line]);
            let start = line + 1;
            if start >= n {
                return None;
            }
            let mut j = start;
            let mut last_end = start;
            while j < n {
                match &lines[j].kind {
                    LineKind::ListContinuation { indent: ci } if *ci >= indent => {
                        j += 1;
                        last_end = j;
                    }
                    LineKind::ListItem { indent: ci, .. } if *ci > indent => {
                        j += 1;
                        last_end = j;
                    }
                    LineKind::ListItem { .. } | LineKind::ListContinuation { .. } => break,
                    LineKind::Blank => {
                        j += 1;
                    }
                    _ => {
                        let b = blocks.get(*block_of.get(j)?)?;
                        if matches!(
                            b.kind,
                            BlockKind::Paragraph | BlockKind::Heading(_) | BlockKind::FrontMatter
                        ) {
                            break;
                        }
                        if leading_cols(src, &lines[j]) >= item_cols {
                            j = b.lines.end.max(j + 1);
                            last_end = j;
                        } else {
                            break;
                        }
                    }
                }
            }
            if last_end > start && last_end < n && block_of[last_end - 1] == block_of[last_end] {
                let b = &blocks[block_of[last_end]];
                if !matches!(b.kind, BlockKind::ListItem) {
                    last_end = b.lines.start.max(start);
                }
            }
            (last_end > start).then_some(start..last_end)
        }
        _ => None,
    }
}

fn trim_trailing_blanks(lines: &[Line], start: usize, mut end: usize) -> usize {
    while end > start && lines[end - 1].kind == LineKind::Blank {
        end -= 1;
    }
    end
}

fn snap_end_to_block_boundary(
    lines: &[Line],
    blocks: &[Block],
    block_of: &[usize],
    start: usize,
    mut end: usize,
) -> usize {
    let n = lines.len();
    if end > start && end < n && block_of[end - 1] == block_of[end] {
        end = blocks[block_of[end]].lines.start.max(start);
        end = trim_trailing_blanks(lines, start, end);
    }
    end
}

fn leading_cols(src: &str, line: &Line) -> usize {
    let bytes = src.as_bytes();
    let end = line.range.end.min(bytes.len());
    let mut p = line.range.start.min(end);
    let mut cols = 0;
    while p < end {
        match bytes[p] {
            b' ' => cols += 1,
            b'\t' => cols += 4 - (cols % 4),
            _ => break,
        }
        p += 1;
    }
    cols
}

fn item_content_cols(src: &str, line: &Line) -> usize {
    let bytes = src.as_bytes();
    let end = line.content_start.min(line.range.end).min(bytes.len());
    let mut p = line.range.start.min(end);
    let mut cols = 0;
    while p < end {
        if bytes[p] == b'\t' {
            cols += 4 - (cols % 4);
        } else {
            cols += 1;
        }
        p += 1;
    }
    cols
}

/// View-local set of folded headings/list-items keyed by source start byte offset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoldState {
    headers: BTreeSet<usize>,
}

impl FoldState {
    pub fn is_empty(&self) -> bool {
        self.headers.is_empty()
    }

    pub fn clear(&mut self) {
        self.headers.clear();
    }

    pub fn contains_offset(&self, line_start: usize) -> bool {
        self.headers.contains(&line_start)
    }

    pub fn insert_offset(&mut self, line_start: usize) -> bool {
        self.headers.insert(line_start)
    }

    pub fn remove_offset(&mut self, line_start: usize) -> bool {
        self.headers.remove(&line_start)
    }

    /// Drops any stored offset that no longer corresponds to a foldable line.
    pub fn retain_valid(&mut self, model: &Model, blocks: &[Block], block_of: &[usize], src: &str) {
        self.headers.retain(|&offset| {
            let line = model.line_index_at(offset);
            model.lines.get(line).map(|l| l.range.start) == Some(offset)
                && fold_range(model, blocks, block_of, src, line).is_some()
        });
    }

    /// Remaps folded header offsets across an edit `(edit_range, insert_len)`
    /// described in pre-edit source coordinates.
    ///
    /// - Offsets strictly before the edit are kept unchanged.
    /// - Offsets strictly after the edit are shifted by `insert_len - edit_range.len()`.
    /// - Any fold whose header block or folded range is touched/removed by the edit is dropped.
    pub fn remap_through_edit(
        &mut self,
        old_model: &Model,
        old_blocks: &[Block],
        old_block_of: &[usize],
        old_src: &str,
        edit_range: Range<usize>,
        insert_len: usize,
    ) {
        if self.headers.is_empty() {
            return;
        }
        let delta = insert_len as isize - edit_range.len() as isize;
        let previous = std::mem::take(&mut self.headers);
        for h_start in previous {
            let h_line = old_model.line_index_at(h_start);
            if old_model.lines.get(h_line).map(|l| l.range.start) != Some(h_start) {
                continue;
            }
            let Some(fr) = fold_range(old_model, old_blocks, old_block_of, old_src, h_line) else {
                continue;
            };
            let f_byte_end = old_model.lines[fr.end - 1].range.end;
            let touched = edit_range.start <= f_byte_end && edit_range.end >= h_start;
            if touched {
                continue;
            }
            if edit_range.end < h_start {
                let shifted = h_start as isize + delta;
                if shifted >= 0 {
                    self.headers.insert(shifted as usize);
                }
            } else {
                self.headers.insert(h_start);
            }
        }
    }
}

/// Precomputed per-line fold metadata for the current document and `FoldState`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoldLayout {
    ranges: Vec<Option<Range<usize>>>,
    hidden: Vec<bool>,
    folded: Vec<bool>,
    hidden_counts: Vec<usize>,
}

impl FoldLayout {
    pub fn compute(
        model: &Model,
        blocks: &[Block],
        block_of: &[usize],
        src: &str,
        folds: &FoldState,
    ) -> Self {
        let n = model.lines.len();
        let mut ranges = Vec::with_capacity(n);
        let mut hidden = vec![false; n];
        let mut folded = vec![false; n];
        let mut hidden_counts = vec![0; n];

        for i in 0..n {
            let r = fold_range(model, blocks, block_of, src, i);
            if let Some(ref range) = r {
                if folds.contains_offset(model.lines[i].range.start) {
                    folded[i] = true;
                    hidden_counts[i] = range.len();
                    for h in hidden.iter_mut().take(range.end).skip(range.start) {
                        *h = true;
                    }
                }
            }
            ranges.push(r);
        }

        Self {
            ranges,
            hidden,
            folded,
            hidden_counts,
        }
    }

    pub fn is_hidden(&self, line: usize) -> bool {
        self.hidden.get(line).copied().unwrap_or(false)
    }

    pub fn is_folded(&self, line: usize) -> bool {
        self.folded.get(line).copied().unwrap_or(false)
    }

    pub fn fold_range(&self, line: usize) -> Option<Range<usize>> {
        self.ranges.get(line).cloned().flatten()
    }

    pub fn hidden_count(&self, line: usize) -> usize {
        self.hidden_counts.get(line).copied().unwrap_or(0)
    }

    pub fn folded_lines(&self) -> Vec<usize> {
        self.folded
            .iter()
            .enumerate()
            .filter_map(|(i, &f)| f.then_some(i))
            .collect()
    }

    pub fn foldable_lines(&self) -> Vec<usize> {
        self.ranges
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.as_ref().map(|_| i))
            .collect()
    }

    /// Nearest visible line strictly before `line`.
    pub fn prev_visible(&self, line: usize) -> Option<usize> {
        let mut i = line.min(self.hidden.len());
        while i > 0 {
            i -= 1;
            if !self.hidden[i] {
                return Some(i);
            }
        }
        None
    }

    /// Nearest visible line strictly after `line`.
    pub fn next_visible(&self, line: usize) -> Option<usize> {
        let mut i = line + 1;
        while i < self.hidden.len() {
            if !self.hidden[i] {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// Nearest visible line at or before `line` (falls back to 0).
    pub fn nearest_visible_at_or_before(&self, line: usize) -> usize {
        if self.hidden.is_empty() {
            return 0;
        }
        let mut i = line.min(self.hidden.len() - 1);
        while i > 0 && self.hidden[i] {
            i -= 1;
        }
        i
    }

    /// Last visible line in the document.
    pub fn last_visible(&self) -> usize {
        self.nearest_visible_at_or_before(self.hidden.len().saturating_sub(1))
    }

    /// Target line to fold for `Cmd-Alt-[` at `caret_line`:
    /// prefers `caret_line` itself if foldable and open, otherwise walks backward
    /// to the nearest enclosing foldable line that is currently open.
    pub fn fold_target_at(&self, caret_line: usize) -> Option<usize> {
        if caret_line >= self.ranges.len() {
            return None;
        }
        if self.ranges[caret_line].is_some() && !self.folded[caret_line] {
            return Some(caret_line);
        }
        let mut h = caret_line;
        loop {
            if let Some(ref r) = self.ranges[h] {
                if !self.folded[h] && (h == caret_line || r.contains(&caret_line)) {
                    return Some(h);
                }
            }
            if h == 0 {
                return None;
            }
            h -= 1;
        }
    }

    /// Target line(s) to unfold for `Cmd-Alt-]` at `caret_line`:
    /// if `caret_line` itself is folded, returns `[caret_line]`; otherwise returns
    /// any folded headers hiding `caret_line`.
    pub fn unfold_targets_at(&self, caret_line: usize) -> Vec<usize> {
        if caret_line >= self.ranges.len() {
            return Vec::new();
        }
        if self.folded[caret_line] {
            return vec![caret_line];
        }
        self.folds_hiding_line(caret_line)
    }

    /// All currently folded header lines whose fold range contains `line`.
    pub fn folds_hiding_line(&self, line: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for (h, r) in self.ranges.iter().enumerate() {
            if self.folded[h] {
                if let Some(range) = r {
                    if range.contains(&line) {
                        out.push(h);
                    }
                }
            }
        }
        out
    }

    /// Folded header line indices whose hidden range contains either endpoint of `selection`.
    /// A selection that only spans *over* a folded section (both endpoints on visible lines,
    /// e.g. SelectAll or Shift-Down across a folded heading) returns empty.
    pub fn folds_covering_selection(&self, model: &Model, selection: &Range<usize>) -> Vec<usize> {
        let mut lines_to_check = Vec::new();
        let start_line = model.line_index_at(selection.start);
        if self.is_hidden(start_line) {
            lines_to_check.push(start_line);
        }
        if !selection.is_empty() {
            let end_line = model.line_index_at(selection.end);
            if end_line != start_line && self.is_hidden(end_line) {
                lines_to_check.push(end_line);
            }
        }
        let mut out = Vec::new();
        for line in lines_to_check {
            for h in self.folds_hiding_line(line) {
                if !out.contains(&h) {
                    out.push(h);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::parse;

    fn build(src: &str) -> (Model, Vec<Block>, Vec<usize>) {
        let model = parse(src);
        let blocks = model.blocks();
        let mut block_of = vec![0; model.lines.len()];
        for (b, block) in blocks.iter().enumerate() {
            for i in block.lines.clone() {
                block_of[i] = b;
            }
        }
        (model, blocks, block_of)
    }

    #[test]
    fn heading_folds_until_same_or_higher_heading_and_preserves_trailing_blanks() {
        let src = "# H1\nintro\n\n## H2\nsub\n\n### H3\ndeep\n\n# Next\ntail\n";
        let (m, b, bo) = build(src);

        // # H1 (line 0) stops before # Next (line 9), trimming blank line 8.
        assert_eq!(fold_range(&m, &b, &bo, src, 0), Some(1..8));
        // ## H2 (line 3) includes ### H3 and stops before # Next (line 9), trimming blank line 8.
        assert_eq!(fold_range(&m, &b, &bo, src, 3), Some(4..8));
        // ### H3 (line 6) stops before # Next (line 9), trimming blank line 8.
        assert_eq!(fold_range(&m, &b, &bo, src, 6), Some(7..8));
        // # Next (line 9) hides `tail` (line 10), keeping final empty line 11 visible.
        assert_eq!(fold_range(&m, &b, &bo, src, 9), Some(10..11));
        // Non-heading / non-list lines are not foldable.
        assert_eq!(fold_range(&m, &b, &bo, src, 1), None);
    }

    #[test]
    fn empty_heading_with_only_blanks_is_not_foldable() {
        let src = "# Empty\n\n# Next\nbody\n";
        let (m, b, bo) = build(src);
        assert_eq!(fold_range(&m, &b, &bo, src, 0), None);
        assert_eq!(fold_range(&m, &b, &bo, src, 2), Some(3..4));
    }

    #[test]
    fn setext_heading_starts_after_underline() {
        let src = "Title\n=====\nbody\n\nNext\n=====\nmore";
        let (m, b, bo) = build(src);
        assert_eq!(fold_range(&m, &b, &bo, src, 0), Some(2..3));
        assert_eq!(fold_range(&m, &b, &bo, src, 4), Some(6..7));

        // H1 (=) folds across nested H2 (-).
        let src2 = "Title\n=====\nbody\n\nSub\n---\nmore";
        let (m2, b2, bo2) = build(src2);
        assert_eq!(fold_range(&m2, &b2, &bo2, src2, 0), Some(2..7));
        assert_eq!(fold_range(&m2, &b2, &bo2, src2, 4), Some(6..7));
    }

    #[test]
    fn nested_list_items_and_continuations_fold_subtrees() {
        let src = "\
- parent
  continuation
  - child 1
    - grandchild
  - child 2
- sibling
  sibling cont";
        let (m, b, bo) = build(src);
        assert_eq!(fold_range(&m, &b, &bo, src, 0), Some(1..5));
        assert_eq!(fold_range(&m, &b, &bo, src, 2), Some(3..4));
        assert_eq!(fold_range(&m, &b, &bo, src, 3), None);
        assert_eq!(fold_range(&m, &b, &bo, src, 4), None);
        assert_eq!(fold_range(&m, &b, &bo, src, 5), Some(6..7));
    }

    #[test]
    fn loose_list_item_includes_indented_second_paragraph_not_trailing_blank() {
        let src = "\
- item 1
  para 1

  para 2

After list";
        let (m, b, bo) = build(src);
        assert_eq!(fold_range(&m, &b, &bo, src, 0), Some(1..4));
    }

    #[test]
    fn widgets_inside_headings_and_list_items_are_never_split() {
        let src = "\
# Section
| A | B |
|---|---|
| 1 | 2 |

```mermaid
graph TD
  A --> B
```

- item with fence
  ```rust
  fn main() {}
  ```

Top paragraph";
        let (m, b, bo) = build(src);
        // Heading covers table + mermaid + list + paragraph.
        let r_h = fold_range(&m, &b, &bo, src, 0).unwrap();
        assert_eq!(r_h, 1..16);
        // Verify boundaries never split any block.
        assert!(r_h.start == 0 || bo[r_h.start - 1] != bo[r_h.start]);
        assert!(r_h.end == m.lines.len() || bo[r_h.end - 1] != bo[r_h.end]);

        // List item at line 10 covers entire indented code block (lines 11..14).
        let r_l = fold_range(&m, &b, &bo, src, 10).unwrap();
        assert_eq!(r_l, 11..14);
        assert_ne!(bo[r_l.start - 1], bo[r_l.start]);
        assert_ne!(bo[r_l.end - 1], bo[r_l.end]);
    }

    #[test]
    fn fold_state_remaps_through_edits() {
        let old_src = "intro\n# H1\nhidden 1\n# H2\nhidden 2\n";
        let (om, ob, obo) = build(old_src);
        let h1_off = om.lines[1].range.start; // 6
        let h2_off = om.lines[3].range.start; // 20

        // Edit before both folds ("intro" -> "intro++", +2 bytes): both shift by +2.
        let mut folds = FoldState::default();
        folds.insert_offset(h1_off);
        folds.insert_offset(h2_off);
        folds.remap_through_edit(&om, &ob, &obo, old_src, 5..5, 2);
        assert!(folds.contains_offset(h1_off + 2));
        assert!(folds.contains_offset(h2_off + 2));

        // Edit inside H1's hidden range: drops H1, keeps H2 shifted.
        let mut folds = FoldState::default();
        folds.insert_offset(h1_off);
        folds.insert_offset(h2_off);
        let h1_body = om.lines[2].range.start;
        folds.remap_through_edit(&om, &ob, &obo, old_src, h1_body..h1_body, 4);
        assert!(!folds.contains_offset(h1_off));
        assert!(folds.contains_offset(h2_off + 4));

        // Edit touching H1's heading line: drops H1, keeps H2 shifted.
        let mut folds = FoldState::default();
        folds.insert_offset(h1_off);
        folds.insert_offset(h2_off);
        folds.remap_through_edit(&om, &ob, &obo, old_src, h1_off + 2..h1_off + 2, 1);
        assert!(!folds.contains_offset(h1_off));
        assert!(folds.contains_offset(h2_off + 1));

        // Edit after H1's range (in H2): keeps H1 unchanged, drops H2.
        let mut folds = FoldState::default();
        folds.insert_offset(h1_off);
        folds.insert_offset(h2_off);
        let h2_body = om.lines[4].range.start;
        folds.remap_through_edit(&om, &ob, &obo, old_src, h2_body..h2_body, 3);
        assert!(folds.contains_offset(h1_off));
        assert!(!folds.contains_offset(h2_off));
    }

    #[test]
    fn layout_navigation_and_selection_unfold_checks() {
        let src = "# H1\na\n## H2\nb\n# H3\nc";
        let (m, b, bo) = build(src);
        let mut folds = FoldState::default();
        folds.insert_offset(m.lines[0].range.start); // folds 1..4

        let layout = FoldLayout::compute(&m, &b, &bo, src, &folds);
        assert_eq!(layout.folded_lines(), vec![0]);
        assert!(layout.is_hidden(1));
        assert!(layout.is_hidden(2));
        assert!(layout.is_hidden(3));
        assert!(!layout.is_hidden(0));
        assert!(!layout.is_hidden(4));
        assert!(!layout.is_hidden(5));
        assert_eq!(layout.hidden_count(0), 3);

        // Navigation skips hidden lines.
        assert_eq!(layout.next_visible(0), Some(4));
        assert_eq!(layout.prev_visible(4), Some(0));

        // Selection spanning over a fold does NOT unfold it.
        let over = m.lines[0].range.end..m.lines[4].range.start;
        assert!(layout.folds_covering_selection(&m, &over).is_empty());

        // Caret or selection landing inside a hidden line identifies line 0 to unfold.
        let inside = m.lines[2].range.start..m.lines[2].range.start;
        assert_eq!(layout.folds_covering_selection(&m, &inside), vec![0]);

        // Unfolding # H1 when ## H2 is also folded keeps ## H2 folded.
        folds.insert_offset(m.lines[2].range.start);
        folds.remove_offset(m.lines[0].range.start);
        let layout2 = FoldLayout::compute(&m, &b, &bo, src, &folds);
        assert!(!layout2.is_hidden(1));
        assert!(!layout2.is_hidden(2));
        assert!(layout2.is_hidden(3));
        assert_eq!(layout2.fold_target_at(1), Some(0));
        assert_eq!(layout2.unfold_targets_at(3), vec![2]);
    }

    #[test]
    fn task_and_ordered_lists_and_trailing_blank_before_sibling() {
        let src = "\
1. [ ] parent task
   - [x] nested bullet

2. sibling ordered";
        let (m, b, bo) = build(src);
        // Blank line 2 stays visible before sibling item 3.
        assert_eq!(fold_range(&m, &b, &bo, src, 0), Some(1..2));
        assert_eq!(fold_range(&m, &b, &bo, src, 3), None);
    }

    #[test]
    fn retain_valid_and_last_visible_and_heading_deletion() {
        let src = "# H1\nhidden\n# H2\nbody";
        let (m, b, bo) = build(src);
        let mut folds = FoldState::default();
        folds.insert_offset(m.lines[0].range.start);
        folds.insert_offset(m.lines[2].range.start);

        // Trailing section folded with no trailing blank: last_visible stops at line 2 (# H2).
        let layout = FoldLayout::compute(&m, &b, &bo, src, &folds);
        assert_eq!(layout.last_visible(), 2);
        assert_eq!(layout.nearest_visible_at_or_before(3), 2);

        // Deleting # H1 line drops fold 0 and shifts fold 2 to offset 0.
        let h1_with_nl = 0..m.lines[1].range.start;
        folds.remap_through_edit(&m, &b, &bo, src, h1_with_nl, 0);
        assert!(!folds.contains_offset(0));
        let shifted_h2 = m.lines[2].range.start - m.lines[1].range.start;
        assert!(folds.contains_offset(shifted_h2));

        // Retain valid drops offsets that no longer correspond to a foldable line.
        let empty = "";
        let (me, be, boe) = build(empty);
        folds.retain_valid(&me, &be, &boe, empty);
        assert!(folds.is_empty());
    }
}
