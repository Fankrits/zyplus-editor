//! Where a dragged row will land, the same rules as react-arborist's
//! `computeDrop`.
//!
//! Each row is split into zones by the pointer height: the middle half of a
//! folder drops *into* it (the folder is highlighted); the top or bottom of a
//! row drops *between* rows, and the pointer's horizontal position picks how
//! far out the drop lands (a line drawn at that indent). On a file system the
//! order inside a folder is fixed, so only the destination folder matters; the
//! line shows which folder that is.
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
    pub cursor: Cursor,
}

/// The nearest row above `index` that is one level shallower.
fn parent_of(rows: &[RowShape], index: usize) -> Option<usize> {
    let depth = rows[index].depth;
    (0..index).rev().find(|&row| rows[row].depth < depth)
}

/// The folder a drop at `level` next to `node` lands in: climb out of `node`
/// while the pointer is further left than its indent.
fn walk_up_from(rows: &[RowShape], node: usize, level: usize) -> Option<usize> {
    let mut drop = node;
    while let Some(parent) = parent_of(rows, drop) {
        if rows[drop].depth > level {
            drop = parent;
        } else {
            break;
        }
    }
    parent_of(rows, drop)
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
                cursor: Cursor::Highlight(node),
            };
        }
    }

    // No row above the line: the very top of the list.
    let Some(above) = above else {
        return Computed {
            parent: below.and_then(|row| parent_of(rows, row)),
            cursor: Cursor::Line { row: 0, level: 0 },
        };
    };

    let above_row = rows[above];
    let line = |level: usize| Cursor::Line {
        row: above + 1,
        level,
    };

    // A file or a closed folder above the line: a sibling of it, or of one of
    // its ancestors, depending on how far left the pointer is.
    if !above_row.is_folder || !above_row.is_open {
        let below_level = below.map_or(0, |row| rows[row].depth);
        let level = bound(hover_level, below_level, above_row.depth);
        return Computed {
            parent: walk_up_from(rows, above, level),
            cursor: line(level),
        };
    }

    // An open folder above the line: sliding right drops as its first child,
    // sliding left drops next to the folder (or further out).
    let level = bound(hover_level, 0, above_row.depth + 1);
    if level > above_row.depth {
        Computed {
            parent: Some(above),
            cursor: line(level),
        }
    } else {
        Computed {
            parent: walk_up_from(rows, above, level),
            cursor: line(level),
        }
    }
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

    #[test]
    fn middle_of_a_folder_highlights_it() {
        let rows = sample();
        let got = compute_drop(&rows, Some(4), 12.0, H, 40.0, INDENT);
        assert_eq!(got.parent, Some(4));
        assert_eq!(got.cursor, Cursor::Highlight(4));
    }

    #[test]
    fn bottom_half_of_a_file_drops_next_to_it_in_its_folder() {
        let rows = sample();
        // Lower half of a.md, pointer over its own indent (level 2).
        let got = compute_drop(&rows, Some(2), 20.0, H, 3.0 * INDENT, INDENT);
        assert_eq!(got.parent, Some(1));
        assert_eq!(got.cursor, Cursor::Line { row: 3, level: 2 });
    }

    #[test]
    fn sliding_left_climbs_out_of_the_folder() {
        let rows = sample();
        // Below b.md (last child of docs); next row is `src` at level 1, so the
        // line can be at level 1 or 2. Pointer at the far left → level 1.
        let got = compute_drop(&rows, Some(3), 20.0, H, 0.0, INDENT);
        assert_eq!(got.parent, Some(0));
        assert_eq!(got.cursor, Cursor::Line { row: 4, level: 1 });
        // Pointer further right → stays inside docs.
        let got = compute_drop(&rows, Some(3), 20.0, H, 3.0 * INDENT, INDENT);
        assert_eq!(got.parent, Some(1));
        assert_eq!(got.cursor, Cursor::Line { row: 4, level: 2 });
    }

    #[test]
    fn below_an_open_folder_the_pointer_picks_first_child_or_sibling() {
        let rows = sample();
        // Bottom edge of the open `docs` folder: right → first child of docs.
        let inside = compute_drop(&rows, Some(1), 23.0, H, 4.0 * INDENT, INDENT);
        assert_eq!(inside.parent, Some(1));
        assert_eq!(inside.cursor, Cursor::Line { row: 2, level: 2 });
        // Left → a sibling of docs, i.e. inside root.
        let outside = compute_drop(&rows, Some(1), 23.0, H, 2.0 * INDENT, INDENT);
        assert_eq!(outside.parent, Some(0));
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
    }

    #[test]
    fn below_the_last_row_drops_next_to_the_last_row() {
        let rows = sample();
        let got = compute_drop(&rows, None, 0.0, H, 2.0 * INDENT, INDENT);
        assert_eq!(got.cursor, Cursor::Line { row: 6, level: 1 });
        assert_eq!(got.parent, Some(0));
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
}
