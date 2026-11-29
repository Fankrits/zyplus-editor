//! Where a dragged row will land, the same rules as react-arborist's
//! `computeDrop`.
//!
//! Each row is split into zones by the pointer height: the middle half of a
//! folder drops *into* it (the folder is highlighted); the top or bottom of a
//! row drops *between* rows, and the pointer's horizontal position picks how
//! far out the drop lands (a line drawn at that indent). A drop between rows
//! names a folder and a slot among its children, so rows can be reordered
//! inside one folder as well as moved to another.
//!
//! Pure functions over row shapes, so the zones are unit-tested without a window.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowShape {
    pub depth: usize,
    pub is_folder: bool,
    pub is_open: bool,
}

/// What to draw while a drag hovers the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    /// Highlight this row: the drop lands inside it.
    Highlight(usize),
    /// A line at the top edge of `row` (`rows.len()` is below the last row),
    /// indented to `level`.
    Line { row: usize, level: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Computed {
    /// Row index of the destination folder; `None` is above all project roots,
    /// where nothing can be dropped.
    pub parent: Option<usize>,
    /// The slot among the destination's children, counted with the dragged rows
    /// still in place (react-arborist's `index`). `None` drops into a highlighted
    /// folder without choosing a slot.
    pub index: Option<usize>,
    pub cursor: Cursor,
}

/// The nearest row above `index` that is one level shallower.
fn parent_of(rows: &[RowShape], index: usize) -> Option<usize> {
    let depth = rows[index].depth;
    (0..index).rev().find(|&row| rows[row].depth < depth)
}

/// Position of `row` among its parent's children: the rows before it that share
/// its depth and parent.
pub fn child_index(rows: &[RowShape], row: usize) -> usize {
    let depth = rows[row].depth;
    (0..row)
        .rev()
        .take_while(|&before| rows[before].depth >= depth)
        .filter(|&before| rows[before].depth == depth)
        .count()
}

/// The drop next to `node` at `level`: climb out of `node` while the pointer is
/// further left than its indent, then land just after the row reached.
fn walk_up_from(rows: &[RowShape], node: usize, level: usize) -> (Option<usize>, usize) {
    let mut drop = node;
    while let Some(parent) = parent_of(rows, drop) {
        if rows[drop].depth > level {
            drop = parent;
        } else {
            break;
        }
    }
    (parent_of(rows, drop), child_index(rows, drop) + 1)
}

/// `n` limited to `min..=max`; when the range is inverted, `min` wins.
fn bound(n: usize, min: usize, max: usize) -> usize {
    n.min(max).max(min)
}

/// The drop for a pointer at (`x`, `y`) over `hovered` (`None` below the last
/// row). `y` is the height inside the row, `x` is measured from where level-0
/// content starts, and `indent` is the width of one level.
pub fn compute_drop(
    rows: &[RowShape],
    hovered: Option<usize>,
    y: f32,
    row_height: f32,
    x: f32,
    indent: f32,
) -> Computed {
    let hovered = hovered.filter(|&row| row < rows.len());
    let in_top_half = y < row_height / 2.0;
    let pad = row_height / 4.0;
    let in_middle = y > pad && y < row_height - pad;
    let at_top = !in_middle && in_top_half;
    let hover_level = ((x - indent).max(0.0) / indent).round() as usize;

    let prev = match hovered {
        Some(row) => row.checked_sub(1),
        None => rows.len().checked_sub(1),
    };
    let next = hovered
        .filter(|&row| row + 1 < rows.len())
        .map(|row| row + 1);

    // The rows just above and below the line the pointer is nearest to.
    let (above, below) = match hovered {
        None => (prev, None),
        Some(node) if rows[node].is_folder => {
            if at_top {
                (prev, Some(node))
            } else if in_middle {
                (Some(node), Some(node))
            } else {
                (Some(node), next)
            }
        }
        Some(node) => {
            if in_top_half {
                (prev, Some(node))
            } else {
                (Some(node), next)
            }
        }
    };

    // Middle of a folder: drop inside it.
    if let Some(node) = hovered {
        if rows[node].is_folder && in_middle {
            return Computed {
                parent: Some(node),
                index: None,
                cursor: Cursor::Highlight(node),
            };
        }
    }

    // No row above the line: the very top of the list.
    let Some(above) = above else {
        return Computed {
            parent: below.and_then(|row| parent_of(rows, row)),
            index: Some(0),
            cursor: Cursor::Line { row: 0, level: 0 },
        };
    };

    let above_row = rows[above];
    let line = |level: usize| Cursor::Line {
        row: above + 1,
        level,
    };
    let beside = |level: usize| {
        let (parent, index) = walk_up_from(rows, above, level);
        Computed {
            parent,
            index: Some(index),
            cursor: line(level),
        }
    };

    // A file or a closed folder above the line: a sibling of it, or of one of
    // its ancestors, depending on how far left the pointer is.
    if !above_row.is_folder || !above_row.is_open {
        let below_level = below.map_or(0, |row| rows[row].depth);
        return beside(bound(hover_level, below_level, above_row.depth));
    }

    // An open folder above the line: sliding right drops as its first child,
    // sliding left drops next to the folder (or further out).
    let level = bound(hover_level, 0, above_row.depth + 1);
    if level > above_row.depth {
        Computed {
            parent: Some(above),
            index: Some(0),
            cursor: line(level),
        }
    } else {
        beside(level)
    }
}

/// The new order of a folder's entries after `moved` (names, in the order they
/// should appear) is dropped at slot `index`. `before` is the folder as it was
/// shown, and `index` counts slots in that list with the dragged rows still in
/// it, so every dragged row that sat before the slot shifts it one place left
/// (`adjustMoveIndex` in react-arborist).
pub fn reordered(before: &[String], moved: &[String], index: usize) -> Vec<String> {
    let slot = index.min(before.len());
    let shift = before[..slot]
        .iter()
        .filter(|name| moved.contains(name))
        .count();
    let mut order: Vec<String> = before
        .iter()
        .filter(|name| !moved.contains(name))
        .cloned()
        .collect();
    let at = (slot - shift).min(order.len());
    order.splice(at..at, moved.iter().cloned());
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: f32 = 25.0;
    const INDENT: f32 = 14.0;

    fn file(depth: usize) -> RowShape {
        RowShape {
            depth,
            is_folder: false,
            is_open: false,
        }
    }

    fn folder(depth: usize, is_open: bool) -> RowShape {
        RowShape {
            depth,
            is_folder: true,
            is_open,
        }
    }

    // 0 root (open)
    // 1   docs (open)
    // 2     a.md
    // 3     b.md
    // 4   src (closed)
    // 5   top.md
    fn sample() -> Vec<RowShape> {
        vec![
            folder(0, true),
            folder(1, true),
            file(2),
            file(2),
            folder(1, false),
            file(1),
        ]
    }

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn child_index_counts_siblings_only() {
        let rows = sample();
        assert_eq!(child_index(&rows, 1), 0);
        assert_eq!(child_index(&rows, 2), 0);
        assert_eq!(child_index(&rows, 3), 1);
        // `src` is the second child of root: docs' children do not count.
        assert_eq!(child_index(&rows, 4), 1);
        assert_eq!(child_index(&rows, 5), 2);
    }

    #[test]
    fn middle_of_a_folder_highlights_it() {
        let rows = sample();
        let got = compute_drop(&rows, Some(4), 12.0, H, 40.0, INDENT);
        assert_eq!(got.parent, Some(4));
        assert_eq!(got.index, None);
        assert_eq!(got.cursor, Cursor::Highlight(4));
    }

    #[test]
    fn bottom_half_of_a_file_drops_after_it_in_its_folder() {
        let rows = sample();
        // Lower half of a.md, pointer over its own indent (level 2).
        let got = compute_drop(&rows, Some(2), 20.0, H, 3.0 * INDENT, INDENT);
        assert_eq!(got.parent, Some(1));
        assert_eq!(got.index, Some(1));
        assert_eq!(got.cursor, Cursor::Line { row: 3, level: 2 });
    }

    #[test]
    fn top_half_of_a_file_drops_before_it() {
        let rows = sample();
        // Upper half of b.md: the line sits between a.md and b.md.
        let got = compute_drop(&rows, Some(3), 3.0, H, 3.0 * INDENT, INDENT);
        assert_eq!(got.parent, Some(1));
        assert_eq!(got.index, Some(1));
        assert_eq!(got.cursor, Cursor::Line { row: 3, level: 2 });
        // Upper half of a.md: before the first child.
        let first = compute_drop(&rows, Some(2), 3.0, H, 3.0 * INDENT, INDENT);
        assert_eq!(first.parent, Some(1));
        assert_eq!(first.index, Some(0));
        assert_eq!(first.cursor, Cursor::Line { row: 2, level: 2 });
    }

    #[test]
    fn sliding_left_climbs_out_of_the_folder() {
        let rows = sample();
        // Below b.md (last child of docs); next row is `src` at level 1, so the
        // line can be at level 1 or 2. Pointer at the far left → level 1.
        let got = compute_drop(&rows, Some(3), 20.0, H, 0.0, INDENT);
        assert_eq!(got.parent, Some(0));
        assert_eq!(got.index, Some(1), "right after docs, before src");
        assert_eq!(got.cursor, Cursor::Line { row: 4, level: 1 });
        // Pointer further right → stays inside docs, after b.md.
        let got = compute_drop(&rows, Some(3), 20.0, H, 3.0 * INDENT, INDENT);
        assert_eq!(got.parent, Some(1));
        assert_eq!(got.index, Some(2));
        assert_eq!(got.cursor, Cursor::Line { row: 4, level: 2 });
    }

    #[test]
    fn below_an_open_folder_the_pointer_picks_first_child_or_sibling() {
        let rows = sample();
        // Bottom edge of the open `docs` folder: right → first child of docs.
        let inside = compute_drop(&rows, Some(1), 23.0, H, 4.0 * INDENT, INDENT);
        assert_eq!(inside.parent, Some(1));
        assert_eq!(inside.index, Some(0));
        assert_eq!(inside.cursor, Cursor::Line { row: 2, level: 2 });
        // Left → a sibling of docs, i.e. inside root, right after docs.
        let outside = compute_drop(&rows, Some(1), 23.0, H, 2.0 * INDENT, INDENT);
        assert_eq!(outside.parent, Some(0));
        assert_eq!(outside.index, Some(1));
        assert_eq!(outside.cursor, Cursor::Line { row: 2, level: 1 });
        // All the way left → next to the project root, where nothing can land.
        let top = compute_drop(&rows, Some(1), 23.0, H, 0.0, INDENT);
        assert_eq!(top.parent, None);
        assert_eq!(top.cursor, Cursor::Line { row: 2, level: 0 });
    }

    #[test]
    fn top_edge_of_a_folder_is_a_line_above_it() {
        let rows = sample();
        let got = compute_drop(&rows, Some(4), 2.0, H, 2.0 * INDENT, INDENT);
        // Above `src` is b.md; the line sits between b.md and src.
        assert_eq!(got.cursor, Cursor::Line { row: 4, level: 1 });
        assert_eq!(got.parent, Some(0));
        assert_eq!(got.index, Some(1));
    }

    #[test]
    fn below_the_last_row_drops_at_the_end_of_the_last_rows_folder() {
        let rows = sample();
        let got = compute_drop(&rows, None, 0.0, H, 2.0 * INDENT, INDENT);
        assert_eq!(got.cursor, Cursor::Line { row: 6, level: 1 });
        assert_eq!(got.parent, Some(0));
        assert_eq!(got.index, Some(3));
    }

    #[test]
    fn above_the_first_row_has_no_destination() {
        let rows = sample();
        let got = compute_drop(&rows, Some(0), 2.0, H, 0.0, INDENT);
        assert_eq!(got.cursor, Cursor::Line { row: 0, level: 0 });
        assert_eq!(got.parent, None);
    }

    #[test]
    fn empty_tree_has_nothing_to_drop_on() {
        let got = compute_drop(&[], None, 0.0, H, 0.0, INDENT);
        assert_eq!(got.parent, None);
    }

    #[test]
    fn moving_one_entry_down_and_up_inside_a_folder() {
        let before = names(&["a", "b", "c", "d"]);
        // Drag `a` to the slot below `c` (slot 3): it lands between c and d.
        assert_eq!(
            reordered(&before, &names(&["a"]), 3),
            names(&["b", "c", "a", "d"])
        );
        // Drag `d` to the very top.
        assert_eq!(
            reordered(&before, &names(&["d"]), 0),
            names(&["d", "a", "b", "c"])
        );
        // Dropping just below itself (slot 1 for `a`) changes nothing.
        assert_eq!(reordered(&before, &names(&["a"]), 1), before);
        assert_eq!(reordered(&before, &names(&["a"]), 0), before);
    }

    #[test]
    fn moving_several_entries_keeps_their_order_as_a_block() {
        let before = names(&["a", "b", "c", "d", "e"]);
        // `a` and `c` to the end: b d e a c.
        assert_eq!(
            reordered(&before, &names(&["a", "c"]), 5),
            names(&["b", "d", "e", "a", "c"])
        );
        // `d` and `e` to the top.
        assert_eq!(
            reordered(&before, &names(&["d", "e"]), 0),
            names(&["d", "e", "a", "b", "c"])
        );
        // `b` and `e` to slot 3 (between c and d): `b` sat before the slot, so it
        // shifts one place left.
        assert_eq!(
            reordered(&before, &names(&["b", "e"]), 3),
            names(&["a", "c", "b", "e", "d"])
        );
    }

    #[test]
    fn entries_arriving_from_another_folder_land_at_the_slot() {
        let before = names(&["a", "b", "c"]);
        assert_eq!(
            reordered(&before, &names(&["x", "y"]), 1),
            names(&["a", "x", "y", "b", "c"])
        );
        // A slot past the end appends.
        assert_eq!(
            reordered(&before, &names(&["x"]), 99),
            names(&["a", "b", "c", "x"])
        );
    }
}
