//! Structural operations on the JSON document model that the tree and table
//! views need beyond plain get/set: removing a selection, moving nodes,
//! pasting, converting between types, sorting one node, search and replace,
//! and the small value decorations the tree shows (colour swatches,
//! timestamps, links).
//!
//! Everything here is pure (no GPUI) and unit-tested at the bottom.

use std::cmp::Ordering;

use crate::json_view::{compare_values, parse, parse_lenient, unique_key, JsonPath, Kind, Value};

/// What a node can be converted into from the context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertTo {
    Value,
    Object,
    Array,
}

/// How [`Value::sort_node`] orders a list or an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortSpec {
    /// Dotted property path on list items; empty sorts the items themselves.
    pub property: String,
    pub descending: bool,
}

/// A copied or cut item: the key it had in an object (None for list items) and its value.
pub type ClipEntry = (Option<String>, Value);

fn is_ancestor(ancestor: &[usize], path: &[usize]) -> bool {
    path.len() > ancestor.len() && path.starts_with(ancestor)
}

/// Top-level paths only (a selected folder and its own children count once),
/// sorted in document order, no duplicates.
pub fn top_level_paths(paths: &[JsonPath]) -> Vec<JsonPath> {
    let mut sorted: Vec<JsonPath> = paths.to_vec();
    sorted.sort();
    sorted.dedup();
    let mut out: Vec<JsonPath> = Vec::new();
    for path in sorted {
        if out.iter().any(|kept| is_ancestor(kept, &path)) {
            continue;
        }
        out.push(path);
    }
    out
}

/// The value found by following dotted property names from `value`.
/// An empty path is the value itself. Only objects are walked.
pub fn property_of<'a>(value: &'a Value, dotted: &str) -> Option<&'a Value> {
    if dotted.is_empty() {
        return Some(value);
    }
    let mut cur = value;
    for part in dotted.split('.') {
        cur = cur.member(part)?;
    }
    Some(cur)
}

impl Value {
    /// Removes several nodes at once. Nodes inside another selected node go
    /// with it. Nothing changes when any path is missing or is the root.
    pub fn remove_many(&mut self, paths: &[JsonPath]) -> Result<usize, String> {
        let paths = top_level_paths(paths);
        if paths.is_empty() {
            return Ok(0);
        }
        if paths.iter().any(|p| p.is_empty()) {
            return Err("The top-level value cannot be deleted".to_string());
        }
        if paths.iter().any(|p| self.get(p).is_none()) {
            return Err("No value at that path".to_string());
        }
        // Later siblings first, so earlier paths stay valid.
        for path in paths.iter().rev() {
            self.delete(path)?;
        }
        Ok(paths.len())
    }

    /// Duplicates several nodes, each right after itself. Returns where the copies are.
    pub fn duplicate_many(&mut self, paths: &[JsonPath]) -> Result<Vec<JsonPath>, String> {
        let paths = top_level_paths(paths);
        if paths.is_empty() {
            return Err("Nothing to duplicate".to_string());
        }
        if paths.iter().any(|p| p.is_empty()) {
            return Err("The top-level value cannot be duplicated".to_string());
        }
        if paths.iter().any(|p| self.get(p).is_none()) {
            return Err("No value at that path".to_string());
        }
        // Last first, so a copy never shifts a path still to be handled.
        for path in paths.iter().rev() {
            self.duplicate(path)?;
        }
        Ok(paths
            .iter()
            .map(|p| {
                let mut out = p.clone();
                for k in 0..p.len() {
                    let earlier = paths
                        .iter()
                        .filter(|q| q.len() == k + 1 && q[..k] == p[..k] && q[k] < p[k])
                        .count();
                    out[k] += earlier;
                }
                if let Some(last) = out.last_mut() {
                    *last += 1;
                }
                out
            })
            .collect())
    }

    /// Items to put on the clipboard for `paths`, in document order. Entries of an
    /// object keep their key; list items have none.
    pub fn clip_entries(&self, paths: &[JsonPath]) -> Vec<ClipEntry> {
        top_level_paths(paths)
            .iter()
            .filter_map(|path| {
                let value = self.get(path)?.clone();
                let key = self.key_at(path).map(str::to_string);
                Some((key, value))
            })
            .collect()
    }

    /// Pastes `items` relative to `target`: appended inside a list or object,
    /// or inserted right after a plain value. A pasted item without a key
    /// gets "key"; a key that is taken gets " 2", " 3", ... Returns the new
    /// nodes' paths. On a top-level plain value the single item replaces it.
    pub fn paste_entries(
        &mut self,
        target: &[usize],
        items: Vec<ClipEntry>,
    ) -> Result<Vec<JsonPath>, String> {
        if items.is_empty() {
            return Err("Nothing to paste".to_string());
        }
        let target_value = self.get(target).ok_or("No value at that path")?;
        let (parent, mut index) = if target_value.is_container() {
            (target.to_vec(), target_value.child_count())
        } else if let Some((last, parent)) = target.split_last() {
            (parent.to_vec(), last + 1)
        } else {
            // A plain top-level value: replace it.
            if items.len() != 1 {
                return Err("Select a list or an object to paste several items".to_string());
            }
            let value = items
                .into_iter()
                .next()
                .map(|(_, v)| v)
                .unwrap_or(Value::Null);
            *self = value;
            return Ok(vec![Vec::new()]);
        };
        let mut out = Vec::with_capacity(items.len());
        for (key, value) in items {
            let path = match self.get(&parent) {
                Some(Value::Array(_)) => self.insert_item(&parent, index, value)?,
                Some(Value::Object(entries)) => {
                    let key = unique_key(entries, key.as_deref().unwrap_or("key"));
                    self.insert_entry(&parent, index, &key, value)?
                }
                _ => return Err("Nothing can be pasted here".to_string()),
            };
            out.push(path);
            index += 1;
        }
        Ok(out)
    }

    /// Inserts `value` as a new item or entry: inside a list or object (at the
    /// end) when `target` is one, otherwise right after `target`. Returns the
    /// new node's path and, for an object entry, its generated key.
    pub fn insert_near(
        &mut self,
        target: &[usize],
        value: Value,
    ) -> Result<(JsonPath, Option<String>), String> {
        let target_value = self.get(target).ok_or("No value at that path")?;
        let (parent, index) = if target_value.is_container() {
            (target.to_vec(), target_value.child_count())
        } else if let Some((last, parent)) = target.split_last() {
            (parent.to_vec(), last + 1)
        } else {
            return Err("Select a list or an object to add to".to_string());
        };
        match self.get(&parent) {
            Some(Value::Array(_)) => Ok((self.insert_item(&parent, index, value)?, None)),
            Some(Value::Object(entries)) => {
                let key = unique_key(entries, "key");
                let path = self.insert_entry(&parent, index, &key, value)?;
                Ok((path, Some(key)))
            }
            _ => Err("Nothing can be added here".to_string()),
        }
    }

    /// Moves the node at `from` into the container `dest_parent` at `dest_index`
    /// (an index among the destination's children as they are before the move).
    /// Refuses to move a node into itself. Returns the node's new path.
    #[cfg_attr(not(test), allow(dead_code))] // the view moves whole selections
    pub fn move_node(
        &mut self,
        from: &[usize],
        dest_parent: &[usize],
        dest_index: usize,
    ) -> Result<JsonPath, String> {
        self.move_nodes(&[from.to_vec()], dest_parent, dest_index)?
            .into_iter()
            .next()
            .ok_or_else(|| "Nothing to move".to_string())
    }

    /// Moves several nodes into the container `dest_parent`, in document order,
    /// starting at `dest_index` (an index among the destination's children as
    /// they are before the move). Nothing changes when the move is refused.
    /// Returns the new paths.
    pub fn move_nodes(
        &mut self,
        from: &[JsonPath],
        dest_parent: &[usize],
        dest_index: usize,
    ) -> Result<Vec<JsonPath>, String> {
        let from = top_level_paths(from);
        if from.is_empty() {
            return Err("Nothing to move".to_string());
        }
        if from.iter().any(|p| p.is_empty()) {
            return Err("The top-level value cannot be moved".to_string());
        }
        if from.iter().any(|p| dest_parent.starts_with(p)) {
            return Err("A value cannot be moved into itself".to_string());
        }
        if !self.get(dest_parent).is_some_and(Value::is_container) {
            return Err("Values can only be moved into a list or an object".to_string());
        }
        let items = self.clip_entries(&from);
        if items.len() != from.len() {
            return Err("No value at that path".to_string());
        }
        // Where the destination sits once the sources are gone.
        let removed_before = |parent: &[usize], below: usize| {
            from.iter()
                .filter(|p| {
                    p.len() == parent.len() + 1 && p.starts_with(parent) && p[parent.len()] < below
                })
                .count()
        };
        let mut dest: JsonPath = Vec::with_capacity(dest_parent.len());
        for &component in dest_parent {
            let shift = removed_before(&dest_orig_prefix(dest_parent, dest.len()), component);
            dest.push(component - shift);
        }
        let index = dest_index - removed_before(dest_parent, dest_index).min(dest_index);
        self.remove_many(&from)?;
        let mut out = Vec::with_capacity(items.len());
        for (n, (key, value)) in items.into_iter().enumerate() {
            let at = index + n;
            let path = match self.get(&dest) {
                Some(Value::Object(entries)) => {
                    let key = unique_key(entries, key.as_deref().unwrap_or("key"));
                    let at = at.min(entries.len());
                    self.insert_entry(&dest, at, &key, value)?
                }
                Some(Value::Array(items)) => {
                    let at = at.min(items.len());
                    self.insert_item(&dest, at, value)?
                }
                _ => return Err("Values can only be moved into a list or an object".to_string()),
            };
            out.push(path);
        }
        Ok(out)
    }

    /// Whether `path` can be converted to `to` (it is not already that shape).
    pub fn can_convert(&self, path: &[usize], to: ConvertTo) -> bool {
        match (self.get(path).map(Value::kind), to) {
            (Some(Kind::Array), ConvertTo::Array) | (Some(Kind::Object), ConvertTo::Object) => {
                false
            }
            (Some(Kind::Array | Kind::Object), ConvertTo::Value) => true,
            (Some(Kind::String), ConvertTo::Value) => {
                matches!(self.get(path), Some(Value::String(s)) if parse_lenient(s).is_ok_and(|v| !v.is_container()) && parse(s).is_ok())
            }
            (Some(_), ConvertTo::Value) => false,
            (Some(_), _) => true,
            (None, _) => false,
        }
    }

    /// Changes the node's shape.
    ///
    /// - to Object: a list becomes an object keyed "0", "1", ...; a string holding
    ///   a JSON object is parsed; anything else becomes `{"value": it}`.
    /// - to Array: an object becomes the list of its values; a string holding a
    ///   JSON list is parsed; anything else becomes a one-item list.
    /// - to Value: an object or list becomes its compact JSON text as a string;
    ///   a string holding a JSON scalar becomes that scalar.
    pub fn convert_node(&mut self, path: &[usize], to: ConvertTo) -> Result<(), String> {
        if !self.can_convert(path, to) {
            return Err("Nothing to convert".to_string());
        }
        let slot = self.get_mut(path).ok_or("No value at that path")?;
        let old = std::mem::replace(slot, Value::Null);
        *slot = match (old, to) {
            (Value::Array(items), ConvertTo::Object) => Value::Object(
                items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (i.to_string(), v))
                    .collect(),
            ),
            (Value::Object(entries), ConvertTo::Array) => {
                Value::Array(entries.into_iter().map(|(_, v)| v).collect())
            }
            (Value::String(s), ConvertTo::Object) => match parse(&s) {
                Ok(v @ Value::Object(_)) => v,
                _ => Value::Object(vec![("value".to_string(), Value::String(s))]),
            },
            (Value::String(s), ConvertTo::Array) => match parse(&s) {
                Ok(v @ Value::Array(_)) => v,
                _ => Value::Array(vec![Value::String(s)]),
            },
            (other, ConvertTo::Object) => Value::Object(vec![("value".to_string(), other)]),
            (other, ConvertTo::Array) => Value::Array(vec![other]),
            (container @ (Value::Array(_) | Value::Object(_)), ConvertTo::Value) => {
                Value::String(container.to_compact())
            }
            (Value::String(s), ConvertTo::Value) => parse(&s).unwrap_or(Value::String(s)),
            (other, ConvertTo::Value) => other,
        };
        Ok(())
    }

    /// Sorts the list or object at `path`. A list sorts by `spec.property` of its
    /// items (or by the items themselves when that is empty); items missing the
    /// property go last. An object sorts by key.
    pub fn sort_node(&mut self, path: &[usize], spec: &SortSpec) -> Result<(), String> {
        let node = self.get_mut(path).ok_or("No value at that path")?;
        match node {
            Value::Array(items) => {
                let property = spec.property.as_str();
                items.sort_by(|a, b| {
                    let ord = match (property_of(a, property), property_of(b, property)) {
                        (Some(x), Some(y)) => compare_values(x, y),
                        (Some(_), None) => Ordering::Less,
                        (None, Some(_)) => Ordering::Greater,
                        (None, None) => Ordering::Equal,
                    };
                    // Missing values stay last in either direction.
                    let missing =
                        property_of(a, property).is_none() || property_of(b, property).is_none();
                    if spec.descending && !missing {
                        ord.reverse()
                    } else {
                        ord
                    }
                });
                Ok(())
            }
            Value::Object(entries) => {
                entries.sort_by(|a, b| {
                    let ord = a.0.cmp(&b.0);
                    if spec.descending {
                        ord.reverse()
                    } else {
                        ord
                    }
                });
                Ok(())
            }
            _ => Err("Only a list or an object can be sorted".to_string()),
        }
    }

    /// Sorts a list of objects by one column. Rows whose cell is missing go last.
    pub fn sort_rows_by(&mut self, column: &[String], descending: bool) -> Result<(), String> {
        let Value::Array(items) = self else {
            return Err("Only a list can be sorted".to_string());
        };
        let cell = |v: &Value| -> Option<Value> {
            if column.is_empty() {
                return Some(v.clone());
            }
            let mut cur = v;
            for part in column {
                cur = cur.member(part)?;
            }
            Some(cur.clone())
        };
        items.sort_by(|a, b| match (cell(a), cell(b)) {
            (Some(x), Some(y)) => {
                let ord = compare_values(&x, &y);
                if descending {
                    ord.reverse()
                } else {
                    ord
                }
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        });
        Ok(())
    }

    /// Replaces case-insensitive occurrences of `find` in keys and in the text
    /// of plain values, under `path` and everything below it. A number, boolean
    /// or null whose text no longer parses as one keeps its old value. With
    /// `only` set, just that node (its own key and value, not its children).
    /// Returns how many nodes changed.
    pub fn replace_text(&mut self, find: &str, with: &str, only: Option<&[usize]>) -> usize {
        if find.is_empty() {
            return 0;
        }
        match only {
            Some(path) => {
                let key = self.key_at(path).map(str::to_string);
                let mut changed = 0;
                if let Some(key) = key {
                    let next = replace_nocase(&key, find, with);
                    if next != key && self.rename_key(path, &next).is_ok() {
                        changed += 1;
                    }
                }
                if let Some(slot) = self.get_mut(path) {
                    if !slot.is_container() && replace_in_scalar(slot, find, with) {
                        changed += 1;
                    }
                }
                changed
            }
            None => self.replace_deep(find, with),
        }
    }

    fn replace_deep(&mut self, find: &str, with: &str) -> usize {
        match self {
            Value::Array(items) => items.iter_mut().map(|v| v.replace_deep(find, with)).sum(),
            Value::Object(entries) => {
                let mut changed = 0;
                for i in 0..entries.len() {
                    let next = replace_nocase(&entries[i].0, find, with);
                    let clash = entries
                        .iter()
                        .enumerate()
                        .any(|(j, (k, _))| j != i && *k == next);
                    if next != entries[i].0 && !clash {
                        entries[i].0 = next;
                        changed += 1;
                    }
                    changed += entries[i].1.replace_deep(find, with);
                }
                changed
            }
            scalar => usize::from(replace_in_scalar(scalar, find, with)),
        }
    }
}

fn replace_in_scalar(value: &mut Value, find: &str, with: &str) -> bool {
    let (text, is_string) = match &*value {
        Value::String(s) => (s.clone(), true),
        other => (other.to_compact(), false),
    };
    let next = replace_nocase(&text, find, with);
    if next == text {
        return false;
    }
    if is_string {
        *value = Value::String(next);
        return true;
    }
    match parse(&next) {
        Ok(parsed) if !parsed.is_container() => {
            *value = parsed;
            true
        }
        _ => false,
    }
}

/// Replaces every case-insensitive occurrence of `find` in `text`.
pub fn replace_nocase(text: &str, find: &str, with: &str) -> String {
    if find.is_empty() {
        return text.to_string();
    }
    let lower = text.to_lowercase();
    let needle = find.to_lowercase();
    // Offsets into the lowercase copy only line up when lowercasing kept every length.
    if lower.len() != text.len() {
        return text.replace(find, with);
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut from = 0;
    while let Some(found) = lower[from..].find(&needle) {
        let start = from + found;
        let end = start + needle.len();
        if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            from = start + 1;
            while from < text.len() && !text.is_char_boundary(from) {
                from += 1;
            }
            continue;
        }
        out.push_str(&text[last..start]);
        out.push_str(with);
        last = end;
        from = end;
    }
    out.push_str(&text[last..]);
    out
}

/// Dotted property paths found on the items of a list of objects (the choices
/// for sorting by a property): leaves of nested objects down to three levels,
/// in first-seen order. Empty for anything else.
pub fn item_fields(node: &Value) -> Vec<String> {
    fn walk(value: &Value, prefix: &str, depth: usize, out: &mut Vec<String>) {
        if let Value::Object(entries) = value {
            for (key, child) in entries {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                match child {
                    Value::Object(inner) if depth < 3 && !inner.is_empty() => {
                        walk(child, &path, depth + 1, out)
                    }
                    _ => {
                        if !out.contains(&path) {
                            out.push(path);
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    if let Value::Array(items) = node {
        for item in items {
            walk(item, "", 1, &mut out);
        }
    }
    out
}

/// Byte offset in `text` of a 1-based line and (character) column.
pub fn offset_of(text: &str, line: usize, column: usize) -> usize {
    let mut offset = 0;
    for (i, l) in text.split('\n').enumerate() {
        if i + 1 == line {
            let chars = column.saturating_sub(1);
            return offset
                + l.char_indices()
                    .nth(chars)
                    .map(|(b, _)| b)
                    .unwrap_or(l.len());
        }
        offset += l.len() + 1;
    }
    text.len()
}

// ---------------------------------------------------------------------------
// Value decorations
// ---------------------------------------------------------------------------

/// An `rgb` triple for strings like `#abc`, `#aabbcc`, `#aabbccdd`, `rgb(1, 2, 3)`
/// or `rgba(1, 2, 3, 0.5)` (the alpha is ignored).
pub fn colour_of(text: &str) -> Option<(u8, u8, u8)> {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix('#') {
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |s: &str| u8::from_str_radix(s, 16).ok();
        return match hex.len() {
            3 | 4 => {
                let digit = |i: usize| byte(&hex[i..i + 1].repeat(2));
                Some((digit(0)?, digit(1)?, digit(2)?))
            }
            6 | 8 => Some((byte(&hex[0..2])?, byte(&hex[2..4])?, byte(&hex[4..6])?)),
            _ => None,
        };
    }
    let lower = t.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let channel = |s: &str| s.parse::<u16>().ok().filter(|n| *n <= 255).map(|n| n as u8);
    Some((channel(parts[0])?, channel(parts[1])?, channel(parts[2])?))
}

/// Whether a string is an http(s) link worth an "open" button.
pub fn is_url(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with("http://") || t.starts_with("https://"))
        && t.len() > 8
        && !t.chars().any(char::is_whitespace)
}

/// "2024-05-01 12:00:00 UTC" for a number that looks like a Unix timestamp in
/// seconds (2001 to 2100) or milliseconds, else None.
pub fn timestamp_label(number: &str) -> Option<String> {
    let n: f64 = number.parse().ok()?;
    if !n.is_finite() || n.fract() != 0.0 {
        return None;
    }
    let secs = if (1_000_000_000.0..4_102_444_800.0).contains(&n) {
        n as i64
    } else if (1_000_000_000_000.0..4_102_444_800_000.0).contains(&n) {
        (n / 1000.0) as i64
    } else {
        return None;
    };
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    Some(format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    ))
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian
/// (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------------------------------------------------------------------------
// Table columns
// ---------------------------------------------------------------------------

/// One column of the table view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    /// Property names from the row object down to the cell. Empty is the row itself.
    pub path: Vec<String>,
}

impl Column {
    pub fn label(&self) -> String {
        if self.path.is_empty() {
            "(value)".to_string()
        } else {
            self.path.join(".")
        }
    }

    /// The cell of `row` in this column, if the row has one.
    pub fn cell<'a>(&self, row: &'a Value) -> Option<&'a Value> {
        let mut cur = row;
        for part in &self.path {
            cur = cur.member(part)?;
        }
        Some(cur)
    }
}

/// How deep nested objects are split into their own columns.
const NESTED_LEVELS: usize = 1;

/// Columns for a list: one per property seen on the rows, in first-seen order.
/// A property whose values are all objects (or missing/null) is split into one
/// column per nested property, one level deep. Rows that are not objects add a
/// leading "(value)" column holding the row itself. A top-level value that is
/// not a list is an error.
pub fn table_columns(doc: &Value) -> Result<Vec<Column>, String> {
    let Value::Array(items) = doc else {
        return Err(
            "The table view shows a list. This file's top level is not a list.".to_string(),
        );
    };
    let mut columns: Vec<Column> = Vec::new();
    if items.iter().any(|item| !matches!(item, Value::Object(_))) {
        columns.push(Column { path: Vec::new() });
    }
    let mut keys: Vec<String> = Vec::new();
    for item in items {
        if let Value::Object(entries) = item {
            for (key, _) in entries {
                if !keys.iter().any(|k| k == key) {
                    keys.push(key.clone());
                }
            }
        }
    }
    for key in keys {
        let mut nested: Vec<String> = Vec::new();
        let mut splits = true;
        let mut seen_object = false;
        for item in items {
            match item.member(&key) {
                Some(Value::Object(entries)) => {
                    seen_object = true;
                    for (k, _) in entries {
                        if !nested.iter().any(|n| n == k) {
                            nested.push(k.clone());
                        }
                    }
                }
                Some(Value::Null) | None => {}
                Some(_) => splits = false,
            }
        }
        if NESTED_LEVELS > 0 && splits && seen_object && !nested.is_empty() {
            for k in nested {
                columns.push(Column {
                    path: vec![key.clone(), k],
                });
            }
        } else {
            columns.push(Column { path: vec![key] });
        }
    }
    Ok(columns)
}

/// Sets the cell of row `row` for `column` to `value`, creating the nested
/// object a two-part column needs.
pub fn set_cell(doc: &mut Value, row: usize, column: &Column, value: Value) -> Result<(), String> {
    let row_path = [row];
    match column.path.as_slice() {
        [] => doc.set(&row_path, value),
        [key] => doc.put_key(&row_path, key, value),
        [first, rest @ ..] => {
            let existing = doc.get(&row_path).and_then(|r| r.member(first)).is_some();
            if !existing {
                doc.put_key(&row_path, first, Value::Object(Vec::new()))?;
            }
            let Some(Value::Object(entries)) = doc.get_mut(&row_path) else {
                return Err("The row is not an object".to_string());
            };
            let slot = entries
                .iter_mut()
                .find(|(k, _)| k == first)
                .map(|(_, v)| v)
                .ok_or("No value at that path")?;
            if !matches!(slot, Value::Object(_)) {
                *slot = Value::Object(Vec::new());
            }
            let mut cur = slot;
            for (n, part) in rest.iter().enumerate() {
                let Value::Object(entries) = cur else {
                    return Err("The cell is not inside an object".to_string());
                };
                if n + 1 == rest.len() {
                    match entries.iter_mut().find(|(k, _)| k == part) {
                        Some((_, slot)) => *slot = value,
                        None => entries.push((part.clone(), value)),
                    }
                    return Ok(());
                }
                let at = match entries.iter().position(|(k, _)| k == part) {
                    Some(at) => at,
                    None => {
                        entries.push((part.clone(), Value::Object(Vec::new())));
                        entries.len() - 1
                    }
                };
                cur = &mut entries[at].1;
            }
            Ok(())
        }
    }
}

/// The first `len` components of `path`.
fn dest_orig_prefix(path: &[usize], len: usize) -> JsonPath {
    path[..len].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Value {
        parse(text).unwrap()
    }

    #[test]
    fn remove_many_handles_nested_and_order() {
        let mut doc = v(r#"{"a":[1,2,3],"b":{"x":1},"c":4}"#);
        let n = doc
            .remove_many(&[vec![0, 0], vec![0, 2], vec![1], vec![1, 0], vec![0, 0]])
            .unwrap();
        assert_eq!(n, 3);
        assert_eq!(doc.to_compact(), r#"{"a":[2],"c":4}"#);
        assert!(doc.remove_many(&[vec![]]).is_err());
        assert!(doc.remove_many(&[vec![9]]).is_err());
        assert_eq!(doc.to_compact(), r#"{"a":[2],"c":4}"#);
    }

    #[test]
    fn clip_and_paste_round_trip() {
        let mut doc = v(r#"{"a":1,"b":[10,20],"c":3}"#);
        let clip = doc.clip_entries(&[vec![0], vec![2]]);
        assert_eq!(clip.len(), 2);
        assert_eq!(clip[0].0.as_deref(), Some("a"));
        // Paste into the list: keys are dropped, values appended.
        let paths = doc.paste_entries(&[1], clip.clone()).unwrap();
        assert_eq!(paths, vec![vec![1, 2], vec![1, 3]]);
        assert_eq!(doc.to_compact(), r#"{"a":1,"b":[10,20,1,3],"c":3}"#);
        // Paste next to a plain value inside an object: keys made unique.
        let paths = doc.paste_entries(&[0], clip).unwrap();
        assert_eq!(paths, vec![vec![1], vec![2]]);
        assert_eq!(doc.key_at(&[1]), Some("a 2"));
        assert_eq!(doc.key_at(&[2]), Some("c 2"));
    }

    #[test]
    fn paste_replaces_a_top_level_scalar() {
        let mut doc = v("5");
        doc.paste_entries(&[], vec![(None, v("[1]"))]).unwrap();
        assert_eq!(doc.to_compact(), "[1]");
        let mut doc = v("5");
        assert!(doc
            .paste_entries(&[], vec![(None, v("1")), (None, v("2"))])
            .is_err());
    }

    #[test]
    fn insert_near_goes_inside_containers_and_after_scalars() {
        let mut doc = v(r#"{"a":[1],"b":2}"#);
        let (path, key) = doc.insert_near(&[0], Value::Null).unwrap();
        assert_eq!(path, vec![0, 1]);
        assert_eq!(key, None);
        let (path, key) = doc.insert_near(&[1], Value::Null).unwrap();
        assert_eq!(path, vec![2]);
        assert_eq!(key.as_deref(), Some("key"));
        assert_eq!(doc.to_compact(), r#"{"a":[1,null],"b":2,"key":null}"#);
        assert!(v("1").insert_near(&[], Value::Null).is_err());
    }

    #[test]
    fn move_node_adjusts_for_the_removal() {
        // Move item 0 after item 2 in the same list.
        let mut doc = v("[1,2,3,4]");
        let path = doc.move_node(&[0], &[], 3).unwrap();
        assert_eq!(path, vec![2]);
        assert_eq!(doc.to_compact(), "[2,3,1,4]");
        // Move up.
        let mut doc = v("[1,2,3,4]");
        let path = doc.move_node(&[3], &[], 0).unwrap();
        assert_eq!(path, vec![0]);
        assert_eq!(doc.to_compact(), "[4,1,2,3]");
        // Move into a later sibling container: its index shifts down.
        let mut doc = v(r#"[1,[],3]"#);
        let path = doc.move_node(&[0], &[1], 0).unwrap();
        assert_eq!(path, vec![0, 0]);
        assert_eq!(doc.to_compact(), "[[1],3]");
        // Object entries keep unique keys.
        let mut doc = v(r#"{"a":1,"b":{"a":2}}"#);
        let path = doc.move_node(&[0], &[1], 1).unwrap();
        assert_eq!(doc.to_compact(), r#"{"b":{"a":2,"a 2":1}}"#);
        assert_eq!(path, vec![0, 1]);
        // Never into itself.
        let mut doc = v(r#"{"a":{"b":{}}}"#);
        assert!(doc.move_node(&[0], &[0, 0], 0).is_err());
        assert!(doc.move_node(&[0], &[0], 0).is_err());
        assert!(doc.move_node(&[], &[0], 0).is_err());
    }

    #[test]
    fn convert_between_shapes() {
        let mut doc = v(r#"{"l":[1,2],"o":{"a":1,"b":2},"s":"x","j":"{\"k\":1}"}"#);
        assert!(!doc.can_convert(&[0], ConvertTo::Array));
        doc.convert_node(&[0], ConvertTo::Object).unwrap();
        assert_eq!(doc.get(&[0]).unwrap().to_compact(), r#"{"0":1,"1":2}"#);
        doc.convert_node(&[1], ConvertTo::Array).unwrap();
        assert_eq!(doc.get(&[1]).unwrap().to_compact(), "[1,2]");
        doc.convert_node(&[2], ConvertTo::Array).unwrap();
        assert_eq!(doc.get(&[2]).unwrap().to_compact(), r#"["x"]"#);
        doc.convert_node(&[3], ConvertTo::Object).unwrap();
        assert_eq!(doc.get(&[3]).unwrap().to_compact(), r#"{"k":1}"#);
        doc.convert_node(&[1], ConvertTo::Value).unwrap();
        assert_eq!(doc.get(&[1]).unwrap(), &Value::String("[1,2]".to_string()));
        // A string holding a JSON scalar can be turned back into it.
        assert!(!doc.can_convert(&[1], ConvertTo::Value));
        let mut doc = v(r#"["12345678901234567890", "hello"]"#);
        assert!(doc.can_convert(&[0], ConvertTo::Value));
        assert!(!doc.can_convert(&[1], ConvertTo::Value));
        doc.convert_node(&[0], ConvertTo::Value).unwrap();
        assert_eq!(doc.get(&[0]).unwrap().to_compact(), "12345678901234567890");
    }

    #[test]
    fn sorting_a_node() {
        let mut doc = v(r#"[{"n":3},{"n":1},{"m":0},{"n":2}]"#);
        let spec = SortSpec {
            property: "n".to_string(),
            descending: false,
        };
        doc.sort_node(&[], &spec).unwrap();
        assert_eq!(doc.to_compact(), r#"[{"n":1},{"n":2},{"n":3},{"m":0}]"#);
        doc.sort_node(
            &[],
            &SortSpec {
                descending: true,
                ..spec
            },
        )
        .unwrap();
        assert_eq!(doc.to_compact(), r#"[{"n":3},{"n":2},{"n":1},{"m":0}]"#);
        let mut doc = v(r#"{"b":1,"a":2,"c":0}"#);
        doc.sort_node(
            &[],
            &SortSpec {
                property: String::new(),
                descending: true,
            },
        )
        .unwrap();
        assert_eq!(doc.to_compact(), r#"{"c":0,"b":1,"a":2}"#);
        assert!(v("1")
            .sort_node(
                &[],
                &SortSpec {
                    property: String::new(),
                    descending: false
                }
            )
            .is_err());
        let mut doc = v(r#"[{"a":{"b":2}},{"a":{"b":1}}]"#);
        doc.sort_node(
            &[],
            &SortSpec {
                property: "a.b".to_string(),
                descending: false,
            },
        )
        .unwrap();
        assert_eq!(doc.to_compact(), r#"[{"a":{"b":1}},{"a":{"b":2}}]"#);
    }

    #[test]
    fn sorting_rows_by_a_column() {
        let mut doc = v(r#"[{"a":{"b":2}},{"a":{"b":1}},{"c":1}]"#);
        doc.sort_rows_by(&["a".to_string(), "b".to_string()], false)
            .unwrap();
        assert_eq!(doc.to_compact(), r#"[{"a":{"b":1}},{"a":{"b":2}},{"c":1}]"#);
        doc.sort_rows_by(&["a".to_string(), "b".to_string()], true)
            .unwrap();
        assert_eq!(doc.to_compact(), r#"[{"a":{"b":2}},{"a":{"b":1}},{"c":1}]"#);
    }

    #[test]
    fn replace_text_in_keys_and_values() {
        let mut doc = v(r#"{"Name":"Alice","n":12,"t":true,"deep":{"name":"ALICE"}}"#);
        let n = doc.replace_text("alice", "Bob", None);
        assert_eq!(n, 2);
        assert_eq!(
            doc.to_compact(),
            r#"{"Name":"Bob","n":12,"t":true,"deep":{"name":"Bob"}}"#
        );
        let n = doc.replace_text("name", "id", None);
        assert_eq!(n, 2);
        assert_eq!(doc.key_at(&[0]), Some("id"));
        // A number edited into text that is not a number keeps its value.
        assert_eq!(doc.replace_text("1", "x", None), 0);
        assert_eq!(doc.replace_text("1", "9", None), 1);
        assert_eq!(doc.get(&[1]).unwrap().to_compact(), "92");
        // Only the one node.
        let mut doc = v(r#"{"a":"aa","b":"aa"}"#);
        assert_eq!(doc.replace_text("a", "x", Some(&[1])), 1);
        assert_eq!(doc.to_compact(), r#"{"a":"aa","b":"xx"}"#);
    }

    #[test]
    fn replace_nocase_keeps_unmatched_text() {
        assert_eq!(replace_nocase("Hello hello", "HELLO", "x"), "x x");
        assert_eq!(replace_nocase("ภาษา ไทย", "ไทย", "TH"), "ภาษา TH");
        assert_eq!(replace_nocase("abc", "", "x"), "abc");
    }

    #[test]
    fn offsets_from_line_and_column() {
        let text = "{\n  \"a\": 1,\n  \"b\": ]\n}";
        assert_eq!(offset_of(text, 1, 1), 0);
        assert_eq!(offset_of(text, 2, 3), 4);
        assert_eq!(&text[offset_of(text, 3, 8)..][..1], "]");
        assert_eq!(offset_of(text, 99, 1), text.len());
        assert_eq!(offset_of("ไทย x", 1, 3), "ไท".len());
    }

    #[test]
    fn colours_urls_and_timestamps() {
        assert_eq!(colour_of("#fff"), Some((255, 255, 255)));
        assert_eq!(colour_of("#FF8000"), Some((255, 128, 0)));
        assert_eq!(colour_of("#ff800080"), Some((255, 128, 0)));
        assert_eq!(colour_of("rgb(1, 2, 3)"), Some((1, 2, 3)));
        assert_eq!(colour_of("rgba(1,2,3,0.5)"), Some((1, 2, 3)));
        assert_eq!(colour_of("rgb(1,2,300)"), None);
        assert_eq!(colour_of("#12"), None);
        assert_eq!(colour_of("#ggg"), None);
        assert_eq!(colour_of("red"), None);
        assert!(is_url("https://example.com/a?b=1"));
        assert!(!is_url("https://"));
        assert!(!is_url("see https://example.com"));
        assert_eq!(
            timestamp_label("1714564800").as_deref(),
            Some("2024-05-01 12:00:00 UTC")
        );
        assert_eq!(
            timestamp_label("1714564800000").as_deref(),
            Some("2024-05-01 12:00:00 UTC")
        );
        assert_eq!(timestamp_label("12345"), None);
        assert_eq!(timestamp_label("1714564800.5"), None);
        assert_eq!(timestamp_label("not a number"), None);
    }

    #[test]
    fn table_columns_split_nested_objects() {
        let doc = v(r#"[{"id":1,"geo":{"lat":1,"lng":2}},{"id":2,"geo":{"lat":3},"tag":"x"}]"#);
        let cols = table_columns(&doc).unwrap();
        let labels: Vec<String> = cols.iter().map(Column::label).collect();
        assert_eq!(labels, ["id", "geo.lat", "geo.lng", "tag"]);
        let rows = match &doc {
            Value::Array(items) => items,
            _ => unreachable!(),
        };
        assert_eq!(cols[1].cell(&rows[1]).unwrap().to_compact(), "3");
        assert!(cols[2].cell(&rows[1]).is_none());
        // A property that is sometimes a scalar stays one column.
        let doc = v(r#"[{"a":{"x":1}},{"a":5}]"#);
        let labels: Vec<String> = table_columns(&doc)
            .unwrap()
            .iter()
            .map(Column::label)
            .collect();
        assert_eq!(labels, ["a"]);
    }

    #[test]
    fn table_columns_for_plain_rows_and_errors() {
        let doc = v(r#"[1,{"a":2},"x"]"#);
        let labels: Vec<String> = table_columns(&doc)
            .unwrap()
            .iter()
            .map(Column::label)
            .collect();
        assert_eq!(labels, ["(value)", "a"]);
        assert!(table_columns(&v("{}")).is_err());
        assert_eq!(table_columns(&v("[]")).unwrap(), Vec::new());
    }

    #[test]
    fn set_cell_creates_nested_objects() {
        let mut doc = v(r#"[{"id":1},{"id":2,"geo":{"lat":1}},3]"#);
        let col = Column {
            path: vec!["geo".to_string(), "lng".to_string()],
        };
        set_cell(&mut doc, 0, &col, v("5")).unwrap();
        set_cell(&mut doc, 1, &col, v("6")).unwrap();
        assert_eq!(
            doc.to_compact(),
            r#"[{"id":1,"geo":{"lng":5}},{"id":2,"geo":{"lat":1,"lng":6}},3]"#
        );
        set_cell(&mut doc, 2, &Column { path: vec![] }, v("4")).unwrap();
        assert_eq!(doc.get(&[2]).unwrap().to_compact(), "4");
        let id = Column {
            path: vec!["id".to_string()],
        };
        set_cell(&mut doc, 0, &id, v("9")).unwrap();
        assert_eq!(
            doc.get(&[0]).unwrap().member("id").unwrap().to_compact(),
            "9"
        );
    }

    #[test]
    fn top_level_paths_drops_nested_and_duplicates() {
        let paths = top_level_paths(&[vec![1, 2], vec![1], vec![0], vec![1, 2], vec![2, 0, 1]]);
        assert_eq!(paths, vec![vec![0], vec![1], vec![2, 0, 1]]);
    }

    #[test]
    fn duplicating_several_nodes_reports_the_copies() {
        let mut doc = v("[1,2,3,[4,5]]");
        let copies = doc.duplicate_many(&[vec![0], vec![2], vec![3, 1]]).unwrap();
        assert_eq!(doc.to_compact(), "[1,1,2,3,3,[4,5,5]]");
        assert_eq!(copies, vec![vec![1], vec![4], vec![5, 2]]);
        for copy in &copies {
            assert!(doc.get(copy).is_some());
        }
        assert!(doc.duplicate_many(&[vec![]]).is_err());
        assert!(doc.duplicate_many(&[]).is_err());
    }

    #[test]
    fn moving_several_nodes_keeps_their_order() {
        let mut doc = v("[1,2,3,4,5]");
        let paths = doc.move_nodes(&[vec![0], vec![3]], &[], 5).unwrap();
        assert_eq!(doc.to_compact(), "[2,3,5,1,4]");
        assert_eq!(paths, vec![vec![3], vec![4]]);
        // Into a container that sits after the removed nodes.
        let mut doc = v(r#"[1,2,[],3]"#);
        let paths = doc.move_nodes(&[vec![0], vec![1]], &[2], 0).unwrap();
        assert_eq!(doc.to_compact(), "[[1,2],3]");
        assert_eq!(paths, vec![vec![0, 0], vec![0, 1]]);
        // Out of one list into another, objects keep their keys.
        let mut doc = v(r#"{"a":{"x":1,"y":2},"b":{}}"#);
        let paths = doc.move_nodes(&[vec![0, 1]], &[1], 0).unwrap();
        assert_eq!(doc.to_compact(), r#"{"a":{"x":1},"b":{"y":2}}"#);
        assert_eq!(paths, vec![vec![1, 0]]);
        assert!(doc.move_nodes(&[vec![0]], &[0], 0).is_err());
        assert!(doc.move_nodes(&[], &[], 0).is_err());
        assert_eq!(doc.to_compact(), r#"{"a":{"x":1},"b":{"y":2}}"#);
    }

    #[test]
    fn fields_for_sorting() {
        let doc = v(r#"[{"id":1,"geo":{"lat":1,"lng":2},"t":[1]},{"id":2,"name":"x","geo":{}}]"#);
        assert_eq!(
            item_fields(&doc),
            ["id", "geo.lat", "geo.lng", "t", "name", "geo"]
        );
        assert!(item_fields(&v("{}")).is_empty());
        assert!(item_fields(&v("[1,2]")).is_empty());
    }
}
