//! Selection model of the sidebar tree, the same as react-arborist's.
//!
//! Four pieces of state: the selected ids, the *focus* (the row the keyboard
//! cursor is on, which can differ from the selection), the *anchor* (where a
//! shift-extend starts) and the *most recent* row added to the selection (where
//! the last shift-extend ended, so the next one can undo it first).
//!
//! Pure logic over visible row ids, so it is unit-tested without a window.

use std::collections::BTreeSet;

use crate::paths;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeSelection {
    ids: BTreeSet<String>,
    anchor: Option<String>,
    recent: Option<String>,
    focus: Option<String>,
}

/// Rows from `start` to `end`, both included and in either order. A missing
/// `start` row counts as the first row; a missing `end` row selects nothing
/// (`nodesBetween` in react-arborist).
fn between<'a>(rows: &'a [String], start: &str, end: &str) -> &'a [String] {
    let Some(to) = rows.iter().position(|row| row == end) else {
        return &[];
    };
    let from = rows.iter().position(|row| row == start).unwrap_or(0);
    &rows[from.min(to)..=from.max(to)]
}

impl TreeSelection {
    pub fn ids(&self) -> &BTreeSet<String> {
        &self.ids
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    pub fn focus(&self) -> Option<&str> {
        self.focus.as_deref()
    }

    #[cfg(test)]
    pub fn anchor(&self) -> Option<&str> {
        self.anchor.as_deref()
    }

    /// Moves the keyboard cursor without touching the selection.
    pub fn set_focus(&mut self, id: &str) {
        self.focus = Some(id.to_string());
    }

    /// Plain click: this row only.
    pub fn select(&mut self, id: &str) {
        self.focus = Some(id.to_string());
        self.ids = BTreeSet::from([id.to_string()]);
        self.anchor = Some(id.to_string());
        self.recent = Some(id.to_string());
    }

    /// Command/Ctrl-click on an unselected row: add it, keep the rest.
    pub fn select_multi(&mut self, id: &str) {
        self.focus = Some(id.to_string());
        self.ids.insert(id.to_string());
        self.anchor = Some(id.to_string());
        self.recent = Some(id.to_string());
    }

    /// Command/Ctrl-click on a selected row: drop just that one.
    pub fn deselect(&mut self, id: &str) {
        self.ids.remove(id);
    }

    /// Shift-click: the range from the anchor to `id` replaces the range the
    /// previous shift-extend made, so rows picked with Command stay picked.
    pub fn select_contiguous(&mut self, rows: &[String], id: &str) {
        let Some(anchor) = self.anchor.clone() else {
            // Nothing was selected yet: there is no range to start from.
            self.select(id);
            return;
        };
        self.focus = Some(id.to_string());
        if let Some(recent) = self.recent.clone() {
            for row in between(rows, &anchor, &recent) {
                self.ids.remove(row);
            }
        }
        for row in between(rows, &anchor, id) {
            self.ids.insert(row.clone());
        }
        self.recent = Some(id.to_string());
    }

    pub fn select_all(&mut self, rows: &[String]) {
        self.ids = rows.iter().cloned().collect();
        self.anchor = rows.first().cloned();
        self.recent = rows.last().cloned();
        self.focus = rows.last().cloned();
    }

    /// Click on empty space: nothing selected. The focus stays where it was.
    pub fn deselect_all(&mut self) {
        self.ids.clear();
        self.anchor = None;
        self.recent = None;
    }

    /// Follows a rename or move: `remap` gives each id's new path.
    pub fn remap(&mut self, remap: impl Fn(&str) -> String) {
        self.ids = self.ids.iter().map(|id| remap(id)).collect();
        for slot in [&mut self.anchor, &mut self.recent, &mut self.focus] {
            if let Some(id) = slot.as_deref() {
                *slot = Some(remap(id));
            }
        }
    }

    /// Forgets everything at or under one of the deleted paths.
    pub fn forget_under(&mut self, gone: &[String]) {
        let is_gone = |id: &str| gone.iter().any(|path| paths::is_under(id, path));
        self.ids.retain(|id| !is_gone(id));
        for slot in [&mut self.anchor, &mut self.recent, &mut self.focus] {
            if slot.as_deref().is_some_and(is_gone) {
                *slot = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn picked(selection: &TreeSelection) -> Vec<&str> {
        selection.ids().iter().map(String::as_str).collect()
    }

    #[test]
    fn plain_select_replaces_and_sets_anchor_and_focus() {
        let mut sel = TreeSelection::default();
        sel.select("a");
        sel.select("b");
        assert_eq!(picked(&sel), ["b"]);
        assert_eq!(sel.focus(), Some("b"));
        assert_eq!(sel.anchor(), Some("b"));
    }

    #[test]
    fn multi_select_adds_and_deselect_removes_only_that_row() {
        let mut sel = TreeSelection::default();
        sel.select("a");
        sel.select_multi("c");
        assert_eq!(picked(&sel), ["a", "c"]);
        sel.deselect("a");
        assert_eq!(picked(&sel), ["c"]);
    }

    #[test]
    fn contiguous_select_extends_from_the_anchor_both_ways() {
        let all = rows(&["a", "b", "c", "d", "e"]);
        let mut sel = TreeSelection::default();
        sel.select("c");
        sel.select_contiguous(&all, "e");
        assert_eq!(picked(&sel), ["c", "d", "e"]);
        // Shrinking past the anchor flips the range instead of keeping the old one.
        sel.select_contiguous(&all, "a");
        assert_eq!(picked(&sel), ["a", "b", "c"]);
        assert_eq!(sel.focus(), Some("a"));
        assert_eq!(sel.anchor(), Some("c"));
    }

    #[test]
    fn contiguous_select_keeps_rows_picked_with_the_command_key() {
        let all = rows(&["a", "b", "c", "d", "e", "f"]);
        let mut sel = TreeSelection::default();
        sel.select("a");
        sel.select_multi("e"); // anchor moves to e
        sel.select_contiguous(&all, "f");
        assert_eq!(picked(&sel), ["a", "e", "f"]);
        sel.select_contiguous(&all, "c");
        assert_eq!(picked(&sel), ["a", "c", "d", "e"]);
    }

    #[test]
    fn contiguous_select_without_an_anchor_selects_the_row() {
        let all = rows(&["a", "b"]);
        let mut sel = TreeSelection::default();
        sel.select_contiguous(&all, "b");
        assert_eq!(picked(&sel), ["b"]);
    }

    #[test]
    fn select_all_and_deselect_all() {
        let all = rows(&["a", "b", "c"]);
        let mut sel = TreeSelection::default();
        sel.select_all(&all);
        assert_eq!(sel.len(), 3);
        assert_eq!(sel.focus(), Some("c"));
        assert_eq!(sel.anchor(), Some("a"));
        sel.deselect_all();
        assert!(sel.is_empty());
        assert_eq!(sel.focus(), Some("c"), "the cursor stays on its row");
    }

    #[test]
    fn focus_moves_without_changing_the_selection() {
        let mut sel = TreeSelection::default();
        sel.select("a");
        sel.set_focus("z");
        assert_eq!(picked(&sel), ["a"]);
        assert_eq!(sel.focus(), Some("z"));
    }

    #[test]
    fn forgetting_deleted_paths_clears_ids_and_cursor() {
        let mut sel = TreeSelection::default();
        sel.select("/p/dir");
        sel.select_multi("/p/dir/x.md");
        sel.select_multi("/p/keep.md");
        sel.set_focus("/p/dir/x.md");
        sel.forget_under(&["/p/dir".to_string()]);
        assert_eq!(picked(&sel), ["/p/keep.md"]);
        assert_eq!(sel.focus(), None);
        assert_eq!(sel.anchor(), Some("/p/keep.md"));
    }
}
