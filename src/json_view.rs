//! JSON editor for the GPUI port: one parsed document shown as Text, Tree or Table.
//!
//! Follows the web extension (`src/extensions/bundles/json.ts`, built on
//! vanilla-jsoneditor). The file's own
//! indentation, line endings and final newline are kept when the view writes
//! back. Numbers are stored as the exact text from the file, so
//! `12345678901234567890` and `1.0` survive every edit.
//!
//! The data layer (`Value`, `parse`, `parse_lenient`, path operations) has no
//! GPUI dependency and is unit-tested at the bottom of this file. The view
//! (`JsonView`) is built on the crate's `Editor`.
//!
//! The Text / Tree / Table switch lives in the tab bar, not in this view, so the
//! view only exposes `set_mode` and `mode`.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;
use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    anchored, deferred, div, px, rgb, uniform_list, AnyElement, AnyWindowHandle, App, ClickEvent,
    ClipboardItem, Context, CursorStyle, Div, DragMoveEvent, ElementId, Entity, FocusHandle,
    Focusable, FontWeight, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, Pixels, Point,
    Rgba, ScrollStrategy, SharedString, Stateful, UniformListScrollHandle, Window,
};

use crate::app_icon;
use crate::editor::{self, mono_font, Editor};
use crate::json_ops::{
    colour_of, is_url, item_fields, offset_of, set_cell, table_columns, timestamp_label,
    top_level_paths, ClipEntry, Column, ConvertTo, SortSpec,
};
use crate::json_query::{self, wizard_fields, wizard_query, FilterOp, Language, Wizard};
use crate::platform::Os;
use crate::theme::Theme;

// ---------------------------------------------------------------------------
// Data layer
// ---------------------------------------------------------------------------

/// Index path from the root: array positions or object entry positions.
/// Entry positions (not keys) make duplicate keys addressable.
pub type JsonPath = Vec<usize>;

const MAX_DEPTH: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// The number exactly as written: "12345678901234567890", "1.0", "1e400".
    Number(String),
    String(String),
    Array(Vec<Value>),
    /// Entries in file order. Duplicate keys are kept as written.
    Object(Vec<(String, Value)>),
}

/// A parse failure with a 1-based line and column (column counts characters).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "line {}, column {}: {}",
            self.line, self.column, self.message
        )
    }
}

fn missing() -> String {
    "No value at that path".to_string()
}

pub(crate) fn child_path(parent: &[usize], index: usize) -> JsonPath {
    let mut path = parent.to_vec();
    path.push(index);
    path
}

/// `base`, or `base 2`, `base 3`, ... whichever is first unused among `entries`.
pub(crate) fn unique_key(entries: &[(String, Value)], base: &str) -> String {
    if !entries.iter().any(|(k, _)| k == base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| !entries.iter().any(|(k, _)| k == candidate))
        .unwrap_or_else(|| base.to_string())
}

fn rank(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Array(_) => 4,
        Value::Object(_) => 5,
    }
}

pub(crate) fn compare_values(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.parse::<f64>(), y.parse::<f64>()) {
            (Ok(x), Ok(y)) if x.is_finite() && y.is_finite() => {
                x.partial_cmp(&y).unwrap_or(Ordering::Equal)
            }
            _ => x.cmp(y),
        },
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::String(x), Value::String(y)) => x.cmp(y),
        _ => {
            if rank(a) == rank(b) {
                a.to_compact().cmp(&b.to_compact())
            } else {
                rank(a).cmp(&rank(b))
            }
        }
    }
}

impl Value {
    /// A number value, if `text` is a JSON number spelled exactly as given.
    #[cfg_attr(not(test), allow(dead_code))] // only the tests construct it so far
    pub fn number(text: &str) -> Option<Value> {
        match parse(text) {
            Ok(Value::Number(t)) if t == text => Some(Value::Number(t)),
            _ => None,
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            Value::Null => Kind::Null,
            Value::Bool(_) => Kind::Bool,
            Value::Number(_) => Kind::Number,
            Value::String(_) => Kind::String,
            Value::Array(_) => Kind::Array,
            Value::Object(_) => Kind::Object,
        }
    }

    pub fn is_container(&self) -> bool {
        matches!(self, Value::Array(_) | Value::Object(_))
    }

    pub fn child_count(&self) -> usize {
        match self {
            Value::Array(items) => items.len(),
            Value::Object(entries) => entries.len(),
            _ => 0,
        }
    }

    /// Children of the container at `path`; 0 when there is none.
    pub fn child_count_at(&self, path: &[usize]) -> usize {
        self.get(path).map_or(0, Value::child_count)
    }

    /// The first entry with this key, for objects.
    pub fn member(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn get(&self, path: &[usize]) -> Option<&Value> {
        let mut cur = self;
        for &i in path {
            cur = match cur {
                Value::Array(items) => items.get(i)?,
                Value::Object(entries) => &entries.get(i)?.1,
                _ => return None,
            };
        }
        Some(cur)
    }

    pub fn get_mut(&mut self, path: &[usize]) -> Option<&mut Value> {
        let mut cur = self;
        for &i in path {
            cur = match cur {
                Value::Array(items) => items.get_mut(i)?,
                Value::Object(entries) => &mut entries.get_mut(i)?.1,
                _ => return None,
            };
        }
        Some(cur)
    }

    /// The key of the entry at `path`, when its parent is an object.
    pub fn key_at(&self, path: &[usize]) -> Option<&str> {
        let (last, parent) = path.split_last()?;
        match self.get(parent)? {
            Value::Object(entries) => entries.get(*last).map(|(k, _)| k.as_str()),
            _ => None,
        }
    }

    /// Replaces the value at `path`. An empty path replaces the whole document.
    pub fn set(&mut self, path: &[usize], value: Value) -> Result<(), String> {
        let slot = self.get_mut(path).ok_or_else(missing)?;
        *slot = value;
        Ok(())
    }

    /// Removes the value at `path` and returns it. The root cannot be removed.
    pub fn delete(&mut self, path: &[usize]) -> Result<Value, String> {
        let Some((last, parent)) = path.split_last() else {
            return Err("The top-level value cannot be deleted".to_string());
        };
        match self.get_mut(parent) {
            Some(Value::Array(items)) if *last < items.len() => Ok(items.remove(*last)),
            Some(Value::Object(entries)) if *last < entries.len() => Ok(entries.remove(*last).1),
            _ => Err(missing()),
        }
    }

    /// Inserts into the array at `parent`, returning the new element's path.
    pub fn insert_item(
        &mut self,
        parent: &[usize],
        index: usize,
        value: Value,
    ) -> Result<JsonPath, String> {
        match self.get_mut(parent) {
            Some(Value::Array(items)) if index <= items.len() => {
                items.insert(index, value);
                Ok(child_path(parent, index))
            }
            Some(Value::Array(_)) => Err("Index is past the end of the list".to_string()),
            _ => Err("Items can only be added to a list".to_string()),
        }
    }

    /// Inserts a new entry into the object at `parent`. Refuses an existing key.
    pub fn insert_entry(
        &mut self,
        parent: &[usize],
        index: usize,
        key: &str,
        value: Value,
    ) -> Result<JsonPath, String> {
        match self.get_mut(parent) {
            Some(Value::Object(entries)) => {
                if entries.iter().any(|(k, _)| k == key) {
                    return Err(format!("A key named \"{key}\" already exists here"));
                }
                if index > entries.len() {
                    return Err("Index is past the end of the object".to_string());
                }
                entries.insert(index.min(entries.len()), (key.to_string(), value));
                Ok(child_path(parent, index))
            }
            _ => Err("Keys can only be added to an object".to_string()),
        }
    }

    /// Sets `key` on the object at `parent`: replaces the first match or appends.
    pub fn put_key(&mut self, parent: &[usize], key: &str, value: Value) -> Result<(), String> {
        match self.get_mut(parent) {
            Some(Value::Object(entries)) => {
                match entries.iter_mut().find(|(k, _)| k == key) {
                    Some((_, slot)) => *slot = value,
                    None => entries.push((key.to_string(), value)),
                }
                Ok(())
            }
            _ => Err("Keys can only be set on an object".to_string()),
        }
    }

    /// Renames the entry at `path`. Refuses a key a sibling already has.
    pub fn rename_key(&mut self, path: &[usize], key: &str) -> Result<(), String> {
        let Some((last, parent)) = path.split_last() else {
            return Err("The top-level value has no key".to_string());
        };
        match self.get_mut(parent) {
            Some(Value::Object(entries)) => {
                if *last >= entries.len() {
                    return Err(missing());
                }
                let clash = entries
                    .iter()
                    .enumerate()
                    .any(|(i, (k, _))| i != *last && k == key);
                if clash {
                    return Err(format!("A key named \"{key}\" already exists here"));
                }
                entries[*last].0 = key.to_string();
                Ok(())
            }
            _ => Err("Only object entries have keys".to_string()),
        }
    }

    /// Inserts a copy of the value at `path` right after it. Object copies get
    /// a fresh key ("name copy", "name copy 2", ...). Returns the copy's path.
    pub fn duplicate(&mut self, path: &[usize]) -> Result<JsonPath, String> {
        let Some((last, parent)) = path.split_last() else {
            return Err("The top-level value cannot be duplicated".to_string());
        };
        let last = *last;
        match self.get_mut(parent) {
            Some(Value::Array(items)) if last < items.len() => {
                let copy = items[last].clone();
                items.insert(last + 1, copy);
                Ok(child_path(parent, last + 1))
            }
            Some(Value::Object(entries)) if last < entries.len() => {
                let key = unique_key(entries, &format!("{} copy", entries[last].0));
                let copy = entries[last].1.clone();
                entries.insert(last + 1, (key, copy));
                Ok(child_path(parent, last + 1))
            }
            _ => Err(missing()),
        }
    }

    /// Sorts object keys A to Z (byte order). With `recursive`, nested objects too.
    pub fn sort_keys(&mut self, recursive: bool) {
        match self {
            Value::Object(entries) => {
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                if recursive {
                    for (_, value) in entries.iter_mut() {
                        value.sort_keys(true);
                    }
                }
            }
            Value::Array(items) if recursive => {
                for item in items.iter_mut() {
                    item.sort_keys(true);
                }
            }
            _ => {}
        }
    }

    /// Sorts array items by type, then value. Changes order, so it is never automatic.
    pub fn sort_arrays(&mut self, recursive: bool) {
        match self {
            Value::Array(items) => {
                if recursive {
                    for item in items.iter_mut() {
                        item.sort_arrays(true);
                    }
                }
                items.sort_by(compare_values);
            }
            Value::Object(entries) if recursive => {
                for (_, value) in entries.iter_mut() {
                    value.sort_arrays(true);
                }
            }
            _ => {}
        }
    }

    /// Index path for an RFC 6901 JSON pointer such as `/users/0/name`.
    /// For duplicate keys, the first entry wins.
    #[cfg_attr(not(test), allow(dead_code))] // only the tests use it so far
    pub fn pointer_path(&self, pointer: &str) -> Option<JsonPath> {
        if pointer.is_empty() {
            return Some(Vec::new());
        }
        let rest = pointer.strip_prefix('/')?;
        let mut path = Vec::new();
        let mut cur = self;
        for raw in rest.split('/') {
            let token = raw.replace("~1", "/").replace("~0", "~");
            let index = match cur {
                Value::Array(items) => {
                    let i: usize = token.parse().ok()?;
                    if i >= items.len() {
                        return None;
                    }
                    i
                }
                Value::Object(entries) => entries.iter().position(|(k, _)| *k == token)?,
                _ => return None,
            };
            path.push(index);
            cur = cur.get(&[index])?;
        }
        Some(path)
    }

    /// Paths of every array and object, root first.
    pub fn container_paths(&self) -> Vec<JsonPath> {
        let mut out = Vec::new();
        self.collect_containers(&mut Vec::new(), &mut out);
        out
    }

    fn collect_containers(&self, path: &mut JsonPath, out: &mut Vec<JsonPath>) {
        if !self.is_container() {
            return;
        }
        out.push(path.clone());
        match self {
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    path.push(i);
                    item.collect_containers(path, out);
                    path.pop();
                }
            }
            Value::Object(entries) => {
                for (i, (_, item)) in entries.iter().enumerate() {
                    path.push(i);
                    item.collect_containers(path, out);
                    path.pop();
                }
            }
            _ => {}
        }
    }

    /// Single-line JSON with no spaces.
    pub fn to_compact(&self) -> String {
        let mut out = String::new();
        write_value(self, None, 0, &mut out);
        out
    }

    /// Multi-line JSON, one `indent` string per level.
    pub fn to_pretty(&self, indent: &str) -> String {
        let mut out = String::new();
        write_value(self, Some(indent), 0, &mut out);
        out
    }
}

fn newline_indent(indent: Option<&str>, depth: usize, out: &mut String) {
    if let Some(unit) = indent {
        out.push('\n');
        for _ in 0..depth {
            out.push_str(unit);
        }
    }
}

fn write_value(value: &Value, indent: Option<&str>, depth: usize, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(text) => out.push_str(text),
        Value::String(s) => write_string(s, out),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline_indent(indent, depth + 1, out);
                write_value(item, indent, depth + 1, out);
            }
            newline_indent(indent, depth, out);
            out.push(']');
        }
        Value::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (key, item)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline_indent(indent, depth + 1, out);
                write_string(key, out);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write_value(item, indent, depth + 1, out);
            }
            newline_indent(indent, depth, out);
            out.push('}');
        }
    }
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Strict RFC 8259 parse. Duplicate keys and number spelling are preserved.
pub fn parse(text: &str) -> Result<Value, ParseError> {
    parse_with(text, false)
}

/// Parse that also accepts common breakage: comments, trailing commas, single
/// quotes, unquoted keys, raw control characters in strings.
pub fn parse_lenient(text: &str) -> Result<Value, ParseError> {
    parse_with(text, true)
}

/// The value typed into a tree, cell or table field. Text that is not valid
/// JSON becomes a string, except input starting with `{`, `[` or `"`, which
/// must parse.
pub fn parse_value_text(input: &str) -> Result<Value, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Nothing to save".to_string());
    }
    match parse(trimmed) {
        Ok(value) => Ok(value),
        Err(e) if trimmed.starts_with(['{', '[', '"']) => Err(e.to_string()),
        Err(_) => Ok(Value::String(trimmed.to_string())),
    }
}

fn parse_with(text: &str, lenient: bool) -> Result<Value, ParseError> {
    let mut p = Parser {
        src: text,
        bytes: text.as_bytes(),
        pos: if text.starts_with('\u{feff}') { 3 } else { 0 },
        lenient,
    };
    p.skip_ws()?;
    if p.pos >= p.bytes.len() {
        return Err(p.fail("Unexpected end of input"));
    }
    let value = p.value(0)?;
    p.skip_ws()?;
    if p.pos < p.bytes.len() {
        return Err(p.fail("Unexpected text after the value"));
    }
    Ok(value)
}

fn locate(src: &str, offset: usize) -> (usize, usize) {
    let bytes = &src.as_bytes()[..offset.min(src.len())];
    let line = bytes.iter().filter(|&&b| b == b'\n').count() + 1;
    let line_start = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    // Count characters, not bytes: skip UTF-8 continuation bytes.
    let column = bytes[line_start..]
        .iter()
        .filter(|&&b| (b & 0xC0) != 0x80)
        .count()
        + 1;
    (line, column)
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    lenient: bool,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_continue(b: u8) -> bool {
    is_ident_start(b) || b.is_ascii_digit()
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn error_at(&self, offset: usize, message: &str) -> ParseError {
        let (line, column) = locate(self.src, offset);
        ParseError {
            line,
            column,
            message: message.to_string(),
        }
    }

    /// Error at the current position. At end of input the message says so.
    fn fail(&self, message: &str) -> ParseError {
        if self.pos >= self.bytes.len() {
            return self.error_at(self.pos, "Unexpected end of input");
        }
        let at_comment = self.bytes[self.pos] == b'/'
            && matches!(self.bytes.get(self.pos + 1), Some(b'/' | b'*'));
        if !self.lenient && at_comment {
            return self.error_at(
                self.pos,
                "Comments are not allowed in JSON (Repair removes them)",
            );
        }
        self.error_at(self.pos, message)
    }

    fn skip_ws(&mut self) -> Result<(), ParseError> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.pos += 1,
                Some(b'/') if self.lenient && self.bytes.get(self.pos + 1) == Some(&b'/') => {
                    while let Some(b) = self.peek() {
                        if b == b'\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                Some(b'/') if self.lenient && self.bytes.get(self.pos + 1) == Some(&b'*') => {
                    let start = self.pos;
                    self.pos += 2;
                    loop {
                        if self.pos + 1 >= self.bytes.len() {
                            return Err(self.error_at(start, "Unterminated comment"));
                        }
                        if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                            self.pos += 2;
                            break;
                        }
                        self.pos += 1;
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, ParseError> {
        if depth > MAX_DEPTH {
            return Err(self.fail("Nested too deeply"));
        }
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Value::String(self.string(b'"')?)),
            Some(b'\'') if self.lenient => Ok(Value::String(self.string(b'\'')?)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(_) => Err(self.fail("Expected a value")),
            None => Err(self.fail("Unexpected end of input")),
        }
    }

    fn literal(&mut self, word: &str, value: Value) -> Result<Value, ParseError> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(self.fail("Expected a value"))
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> Result<Value, ParseError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.fail("Invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if self.digits() == 0 {
                return Err(self.fail("Expected digits after the decimal point"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if self.digits() == 0 {
                return Err(self.fail("Expected digits in the exponent"));
            }
        }
        Ok(Value::Number(self.src[start..self.pos].to_string()))
    }

    fn hex4(&mut self) -> Result<u32, ParseError> {
        let mut code = 0u32;
        for _ in 0..4 {
            let digit = self
                .peek()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or_else(|| self.fail("Invalid \\u escape"))?;
            code = code * 16 + digit;
            self.pos += 1;
        }
        Ok(code)
    }

    /// Reads the part after `\u`. Surrogate pairs combine; a lone surrogate is
    /// an error in strict mode and U+FFFD in lenient mode.
    fn unicode_escape(&mut self) -> Result<char, ParseError> {
        let start = self.pos;
        let hi = self.hex4()?;
        let lone = |p: &Parser<'a>| {
            if p.lenient {
                Ok('\u{FFFD}')
            } else {
                Err(p.error_at(start, "Unpaired surrogate in \\u escape"))
            }
        };
        if (0xD800..0xDC00).contains(&hi) {
            if self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u".as_slice()) {
                let save = self.pos;
                self.pos += 2;
                let lo = self.hex4()?;
                if (0xDC00..0xE000).contains(&lo) {
                    let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                    return Ok(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                }
                self.pos = save;
            }
            return lone(self);
        }
        if (0xDC00..0xE000).contains(&hi) {
            return lone(self);
        }
        Ok(char::from_u32(hi).unwrap_or('\u{FFFD}'))
    }

    fn string(&mut self, quote: u8) -> Result<String, ParseError> {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        let mut run = self.pos;
        loop {
            let Some(b) = self.peek() else {
                return Err(self.error_at(start, "Unterminated string"));
            };
            if b == quote {
                out.push_str(&self.src[run..self.pos]);
                self.pos += 1;
                return Ok(out);
            }
            match b {
                b'\\' => {
                    out.push_str(&self.src[run..self.pos]);
                    let escape_at = self.pos;
                    self.pos += 1;
                    let Some(esc) = self.peek() else {
                        return Err(self.error_at(start, "Unterminated string"));
                    };
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'\'' if self.lenient => out.push('\''),
                        b'u' => out.push(self.unicode_escape()?),
                        _ => return Err(self.error_at(escape_at, "Invalid escape sequence")),
                    }
                    run = self.pos;
                }
                0..=0x1f if !self.lenient => {
                    return Err(
                        self.fail("Control character in string (escape it as \\n, \\t or \\u00XX)")
                    );
                }
                _ => self.pos += 1,
            }
        }
    }

    fn key(&mut self) -> Result<String, ParseError> {
        match self.peek() {
            Some(b'"') => self.string(b'"'),
            Some(b'\'') if self.lenient => self.string(b'\''),
            Some(b) if self.lenient && is_ident_start(b) => {
                let start = self.pos;
                while matches!(self.peek(), Some(c) if is_ident_continue(c)) {
                    self.pos += 1;
                }
                Ok(self.src[start..self.pos].to_string())
            }
            _ => Err(self.fail("Expected a quoted key")),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, ParseError> {
        self.pos += 1;
        let mut entries = Vec::new();
        self.skip_ws()?;
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Object(entries));
        }
        loop {
            let key = self.key()?;
            self.skip_ws()?;
            if self.peek() != Some(b':') {
                return Err(self.fail("Expected ':' after the key"));
            }
            self.pos += 1;
            self.skip_ws()?;
            let value = self.value(depth + 1)?;
            entries.push((key, value));
            self.skip_ws()?;
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws()?;
                    if self.peek() == Some(b'}') {
                        if self.lenient {
                            self.pos += 1;
                            return Ok(Value::Object(entries));
                        }
                        return Err(self.fail("Trailing comma is not allowed in JSON"));
                    }
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Object(entries));
                }
                _ => return Err(self.fail("Expected ',' or '}' after the value")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, ParseError> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws()?;
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_ws()?;
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws()?;
                    if self.peek() == Some(b']') {
                        if self.lenient {
                            self.pos += 1;
                            return Ok(Value::Array(items));
                        }
                        return Err(self.fail("Trailing comma is not allowed in JSON"));
                    }
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(self.fail("Expected ',' or ']' after the value")),
            }
        }
    }
}

/// How a file was written, so the view writes it back the same way.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub indent: String,
    pub crlf: bool,
    pub final_newline: bool,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            indent: "  ".to_string(),
            crlf: false,
            final_newline: false,
        }
    }
}

impl Style {
    /// Indent from the first indented line (tab or spaces), line endings from
    /// the first line break, and whether the text ends in a newline.
    pub fn detect(text: &str) -> Style {
        let indent = text
            .lines()
            .find_map(|line| {
                if let Some(rest) = line.strip_prefix('\t') {
                    return rest
                        .chars()
                        .next()
                        .filter(|c| !c.is_whitespace())
                        .map(|_| "\t".to_string());
                }
                let spaces = line.bytes().take_while(|&b| b == b' ').count();
                if spaces == 0 {
                    return None;
                }
                line[spaces..]
                    .chars()
                    .next()
                    .filter(|c| !c.is_whitespace())
                    .map(|_| line[..spaces].to_string())
            })
            .unwrap_or_else(|| "  ".to_string());
        Style {
            indent,
            crlf: text.contains("\r\n"),
            final_newline: text.ends_with('\n'),
        }
    }

    /// The text the view works on: LF line endings, with the final newline set.
    pub fn render(&self, doc: &Value) -> String {
        let mut out = doc.to_pretty(&self.indent);
        if self.final_newline {
            out.push('\n');
        }
        out
    }

    /// Applies the file's own line endings to LF text.
    pub fn to_file_text(&self, lf_text: &str) -> String {
        if self.crlf {
            lf_text.replace('\n', "\r\n")
        } else {
            lf_text.to_string()
        }
    }
}

/// Text with CRLF turned into LF, for the editor.
pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

const ROW_H: f32 = 26.0;
const INDENT_W: f32 = 16.0;
const MIN_COL_W: f32 = 96.0;
const MAX_COL_W: f32 = 360.0;
const INDEX_W: f32 = 56.0;
const ACTIONS_W: f32 = 84.0;
const MAX_PREVIEW: usize = 240;
const MENU_W: f32 = 210.0;
const MENU_ROW_H: f32 = 26.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Text,
    Tree,
    Table,
}

impl Mode {
    pub fn id(self) -> &'static str {
        match self {
            Mode::Text => "text",
            Mode::Tree => "tree",
            Mode::Table => "table",
        }
    }

    pub fn from_id(id: &str) -> Option<Mode> {
        match id {
            "text" => Some(Mode::Text),
            "tree" => Some(Mode::Tree),
            "table" => Some(Mode::Table),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum EditTarget {
    /// Rename the key of the entry at this path.
    Key(JsonPath),
    /// Replace the value at this path.
    Value(JsonPath),
    /// Set `column` on the row at index `row`.
    Cell { row: usize, column: Column },
}

struct Edit {
    target: EditTarget,
    input: Entity<Editor>,
}

#[derive(Clone, Debug)]
struct TreeRow {
    path: JsonPath,
    depth: usize,
    /// Object key, or the index for array items.
    label: Option<String>,
    is_index: bool,
    kind: Kind,
    preview: String,
    open: bool,
    matched: bool,
    /// `true` for a `true` value; only meaningful for booleans.
    flag: bool,
    /// Swatch for strings that are colours.
    colour: Option<(u8, u8, u8)>,
    /// Date for numbers that look like Unix timestamps.
    stamp: Option<String>,
    /// Link target for strings that are web addresses.
    url: Option<String>,
}

impl TreeRow {
    fn is_container(&self) -> bool {
        matches!(self.kind, Kind::Array | Kind::Object)
    }
}

/// Rows being dragged inside the tree or the table.
#[derive(Clone, Debug)]
struct DragNodes {
    paths: Vec<JsonPath>,
    label: String,
}

struct DragGhost {
    label: SharedString,
    theme: Theme,
}

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .h(px(24.0))
            .flex()
            .items_center()
            .rounded(px(5.0))
            .bg(self.theme.surface)
            .border_1()
            .border_color(self.theme.accent)
            .text_size(px(12.0))
            .text_color(self.theme.fg)
            .child(self.label.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropSlot {
    Before,
    Into,
    After,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DropTarget {
    path: JsonPath,
    slot: DropSlot,
}

/// Where a drop at `fraction` (0 top, 1 bottom) of a row lands. A container
/// takes drops in its middle half; anything else splits at the middle.
fn drop_slot(fraction: f32, container: bool) -> DropSlot {
    if container {
        if fraction < 0.25 {
            DropSlot::Before
        } else if fraction > 0.75 {
            DropSlot::After
        } else {
            DropSlot::Into
        }
    } else if fraction < 0.5 {
        DropSlot::Before
    } else {
        DropSlot::After
    }
}

/// Destination (container path, index among its children) for a drop on `target`.
/// None when the slot has no valid destination (before or after the root).
fn drop_destination(
    target: &[usize],
    slot: DropSlot,
    child_count: usize,
) -> Option<(JsonPath, usize)> {
    match slot {
        DropSlot::Into => Some((target.to_vec(), child_count)),
        DropSlot::Before | DropSlot::After => {
            let (last, parent) = target.split_last()?;
            let index = if slot == DropSlot::Before {
                *last
            } else {
                last + 1
            };
            Some((parent.to_vec(), index))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuCmd {
    EditKey,
    EditValue,
    Duplicate,
    Cut,
    Copy,
    Paste,
    InsertValue,
    InsertObject,
    InsertArray,
    InsertRowAbove,
    InsertRowBelow,
    ToObject,
    ToArray,
    ToValue,
    Sort,
    Transform,
    Extract,
    Remove,
}

#[derive(Clone, Debug)]
struct MenuEntry {
    /// None draws a separator.
    cmd: Option<MenuCmd>,
    label: &'static str,
    danger: bool,
}

impl MenuEntry {
    fn item(cmd: MenuCmd, label: &'static str) -> MenuEntry {
        MenuEntry {
            cmd: Some(cmd),
            label,
            danger: false,
        }
    }

    fn separator() -> MenuEntry {
        MenuEntry {
            cmd: None,
            label: "",
            danger: false,
        }
    }
}

struct ContextMenu {
    position: Point<Pixels>,
    entries: Vec<MenuEntry>,
}

/// The "Sort" dialog: which property to sort a list by, and which way.
struct SortDialog {
    path: JsonPath,
    is_list: bool,
    fields: Vec<String>,
    property: String,
    descending: bool,
}

enum Dialog {
    Sort(SortDialog),
    Transform(Box<TransformDialog>),
}

/// Key context of the JSON view, for its bindings.
pub const KEY_CONTEXT: &str = "JsonView";

pub struct JsonView {
    theme_name: String,
    glass: bool,
    mode: Mode,
    style: Style,
    /// LF text the Text editor shows. Always the source of truth.
    text: String,
    doc: Option<Value>,
    error: Option<ParseError>,
    /// (message, is_error)
    notice: Option<(String, bool)>,
    text_editor: Entity<Editor>,
    search_editor: Entity<Editor>,
    replace_editor: Entity<Editor>,
    show_replace: bool,
    query: String,
    search_dirty: bool,
    search_hits: usize,
    /// Which hit Next / Previous is on.
    search_active: usize,
    expanded: HashSet<JsonPath>,
    edit: Option<Edit>,
    tree_rows: Vec<TreeRow>,
    table_cols: Vec<Column>,
    table_widths: Vec<f32>,
    /// Row indices (into the list) the table shows.
    table_rows: Vec<usize>,
    /// The column the list was last sorted by, and whether descending.
    table_sort: Option<(Vec<String>, bool)>,
    tree_scroll: UniformListScrollHandle,
    table_scroll: UniformListScrollHandle,
    focus: FocusHandle,
    /// The window the current edit started in, so focus can return to the
    /// view once a deferred commit or cancel has dropped the input.
    edit_window: Option<AnyWindowHandle>,
    /// Selected nodes (tree paths, or `[row]` in the table).
    selection: Vec<JsonPath>,
    /// The node keys act on, and the end a shift-range grows from.
    cursor: Option<JsonPath>,
    anchor: Option<JsonPath>,
    menu: Option<ContextMenu>,
    dialog: Option<Dialog>,
    /// What this view last put on the system clipboard, with the entries
    /// behind it, so pasting it back keeps keys and structure.
    clip: Option<(String, Vec<ClipEntry>)>,
    drop_target: Option<DropTarget>,
    /// Called with the full text after every edit, with the file's line endings.
    /// Do not read the view from inside this callback; the view is busy then.
    pub on_change: Option<Box<dyn Fn(&str, &mut App)>>,
}

fn is_secondary(modifiers: &Modifiers) -> bool {
    if Os::current() == Os::Mac {
        modifiers.platform
    } else {
        modifiers.control
    }
}

/// The text a copy puts on the clipboard: one item as itself, several as an
/// object (when they all have keys) or a list.
fn clip_text(entries: &[ClipEntry], indent: &str) -> String {
    match entries {
        [(_, value)] => value.to_pretty(indent),
        _ if entries.iter().all(|(key, _)| key.is_some()) => Value::Object(
            entries
                .iter()
                .map(|(k, v)| (k.clone().unwrap_or_default(), v.clone()))
                .collect(),
        )
        .to_pretty(indent),
        _ => Value::Array(entries.iter().map(|(_, v)| v.clone()).collect()).to_pretty(indent),
    }
}

/// A pasted text as a value: JSON when it parses, else the text itself as a string.
fn parse_clip(text: &str) -> Value {
    parse(text)
        .or_else(|_| parse_lenient(text))
        .unwrap_or_else(|_| Value::String(text.trim_end().to_string()))
}

impl JsonView {
    /// Opens `content`. Starts in Tree when the JSON is valid, else Text.
    pub fn new(content: &str, theme_name: &str, cx: &mut Context<Self>) -> Self {
        let style = Style::detect(content);
        let text = normalize_newlines(content);
        let (doc, error) = match parse(&text) {
            Ok(value) => (Some(value), None),
            Err(e) => (None, Some(e)),
        };
        let theme_name = theme_name.to_string();
        let weak = cx.weak_entity();

        let text_editor = cx.new(|cx| {
            let mut editor = Editor::new(false, cx);
            editor.theme_name = theme_name.clone();
            editor.set_language(Some("json"));
            editor
        });
        let w = weak.clone();
        let initial = text.clone();
        text_editor.update(cx, |editor, cx| {
            editor.set_text(&initial, cx);
            editor.on_change = Some(Box::new(move |t, cx| {
                let t = t.to_string();
                let _ = w.update(cx, |this, cx| this.on_text_input(t, cx));
            }));
        });

        let search_editor = cx.new(|cx| {
            Editor::new(true, cx)
                .with_placeholder("Search")
                .with_padding(6.0, 2.0)
        });
        let w = weak.clone();
        let w_submit = weak.clone();
        search_editor.update(cx, |editor, _| {
            editor.theme_name = theme_name.clone();
            editor.on_change = Some(Box::new(move |t, cx| {
                let t = t.to_string();
                let _ = w.update(cx, |this, cx| {
                    this.query = t;
                    this.search_dirty = true;
                    this.search_active = 0;
                    cx.notify();
                });
            }));
            editor.on_submit = Some(Box::new(move |cx: &mut App| {
                let w = w_submit.clone();
                cx.defer(move |cx| {
                    let _ = w.update(cx, |this, cx| this.step_hit(true, cx));
                });
            }));
        });

        let replace_editor = cx.new(|cx| {
            Editor::new(true, cx)
                .with_placeholder("Replace with")
                .with_padding(6.0, 2.0)
        });
        replace_editor.update(cx, |editor, _| {
            editor.theme_name = theme_name.clone();
        });

        let mode = if doc.is_some() {
            Mode::Tree
        } else {
            Mode::Text
        };
        let mut expanded = HashSet::new();
        expanded.insert(Vec::new());

        JsonView {
            theme_name,
            glass: false,
            mode,
            style,
            text,
            doc,
            error,
            notice: None,
            text_editor,
            search_editor,
            replace_editor,
            show_replace: false,
            query: String::new(),
            search_dirty: false,
            search_hits: 0,
            search_active: 0,
            expanded,
            edit: None,
            tree_rows: Vec::new(),
            table_cols: Vec::new(),
            table_widths: Vec::new(),
            table_rows: Vec::new(),
            table_sort: None,
            tree_scroll: UniformListScrollHandle::new(),
            table_scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            edit_window: None,
            selection: Vec::new(),
            cursor: None,
            anchor: None,
            menu: None,
            dialog: None,
            clip: None,
            drop_target: None,
            on_change: None,
        }
    }

    /// The current document as it would be written to the file.
    pub fn text(&self) -> String {
        self.style.to_file_text(&self.text)
    }

    /// The raw-text editor, for Find and Replace while the Text view is shown.
    pub fn text_editor(&self) -> Entity<Editor> {
        self.text_editor.clone()
    }

    /// "text", "tree" or "table".
    pub fn mode(&self) -> &'static str {
        self.mode.id()
    }

    /// Switches view. Unknown ids are ignored, and Tree and Table are refused
    /// while the text is not valid JSON (only Text can show the error).
    pub fn set_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        let Some(next) = Mode::from_id(mode) else {
            return;
        };
        if next == self.mode || (next != Mode::Text && self.doc.is_none()) {
            return;
        }
        self.mode = next;
        self.edit = None;
        self.menu = None;
        self.dialog = None;
        self.selection.clear();
        self.cursor = None;
        self.anchor = None;
        self.search_dirty = true;
        self.search_active = 0;
        cx.notify();
    }

    pub fn set_theme(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.theme_name == name {
            return;
        }
        self.theme_name = name.to_string();
        let theme = self.theme_name.clone();
        self.text_editor
            .update(cx, |editor, cx| editor.set_theme(&theme, cx));
        self.search_editor
            .update(cx, |editor, cx| editor.set_theme(&theme, cx));
        self.replace_editor
            .update(cx, |editor, cx| editor.set_theme(&theme, cx));
        if let Some(edit) = self.edit.as_ref() {
            let input = edit.input.clone();
            input.update(cx, |editor, cx| editor.set_theme(&theme, cx));
        }
        if let Some(Dialog::Transform(dialog)) = self.dialog.as_ref() {
            for input in [&dialog.query, &dialog.filter_value] {
                let input = input.clone();
                input.update(cx, |editor, cx| editor.set_theme(&theme, cx));
            }
        }
        cx.notify();
    }

    pub fn set_glass(&mut self, glass: bool, cx: &mut Context<Self>) {
        if self.glass == glass {
            return;
        }
        self.glass = glass;
        self.text_editor
            .update(cx, |editor, cx| editor.set_glass(glass, cx));
        cx.notify();
    }

    /// Replaces the whole content, for example after the file changed on disk.
    /// Does not fire `on_change`. No caller yet: the reload path is not wired.
    #[allow(dead_code)]
    pub fn set_content(&mut self, content: &str, cx: &mut Context<Self>) {
        self.style = Style::detect(content);
        self.reparse(normalize_newlines(content));
        self.edit = None;
        self.expanded.clear();
        self.expanded.insert(Vec::new());
        self.selection.clear();
        self.cursor = None;
        self.search_dirty = true;
        self.set_editor_text(cx);
        cx.notify();
    }

    fn reparse(&mut self, text: String) {
        match parse(&text) {
            Ok(value) => {
                self.doc = Some(value);
                self.error = None;
            }
            Err(e) => {
                self.doc = None;
                self.error = Some(e);
            }
        }
        self.text = text;
    }

    fn on_text_input(&mut self, text: String, cx: &mut Context<Self>) {
        self.reparse(text);
        self.notice = None;
        self.search_dirty = true;
        self.table_sort = None;
        self.emit(cx);
    }

    fn set_editor_text(&mut self, cx: &mut Context<Self>) {
        let text = self.text.clone();
        self.text_editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
    }

    fn emit(&mut self, cx: &mut Context<Self>) {
        if let Some(on_change) = self.on_change.as_ref() {
            let out = self.text();
            on_change(&out, cx);
        }
        cx.notify();
    }

    fn notify_user(&mut self, message: impl Into<String>, is_error: bool) {
        self.notice = Some((message.into(), is_error));
    }

    /// Puts `text` into the Text editor as one undo step and tells the parent.
    fn push_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text;
        self.error = None;
        let shown = self.text.clone();
        self.text_editor
            .update(cx, |editor, cx| editor.set_text_undoable(&shown, cx));
        self.search_dirty = true;
        self.emit(cx);
    }

    /// Regenerates the text from the document and tells the parent.
    fn sync_text(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = self.doc.as_ref() {
            let text = self.style.render(doc);
            self.push_text(text, cx);
        }
    }

    /// Runs `f` on the Text editor without its change callback (the view is
    /// already being updated, so the callback could not re-enter it), then
    /// re-reads the text it left.
    fn edit_text_quietly(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Editor, &mut Context<Editor>) -> bool,
    ) -> bool {
        let callback = self.text_editor.update(cx, |e, _| e.on_change.take());
        let changed = self.text_editor.update(cx, |e, cx| f(e, cx));
        let text = self.text_editor.update(cx, |e, _| {
            e.on_change = callback;
            e.text().to_string()
        });
        if changed {
            self.on_text_input(text, cx);
        }
        changed
    }

    /// Applies a change to the document and re-renders the text. Returns None
    /// (and shows the message) if the change is refused.
    fn mutate<T>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Value) -> Result<T, String>,
    ) -> Option<T> {
        let result = match self.doc.as_mut() {
            Some(doc) => f(doc),
            None => Err("Fix the JSON syntax first, or use Repair".to_string()),
        };
        match result {
            Ok(value) => {
                self.notice = None;
                self.selection.clear();
                self.table_sort = None;
                if let (Some(cursor), Some(doc)) = (self.cursor.as_ref(), self.doc.as_ref()) {
                    if doc.get(cursor).is_none() {
                        self.cursor = None;
                        self.anchor = None;
                    }
                }
                self.sync_text(cx);
                Some(value)
            }
            Err(message) => {
                self.notify_user(message, true);
                cx.notify();
                None
            }
        }
    }

    fn repair(&mut self, cx: &mut Context<Self>) {
        match parse_lenient(&self.text) {
            Ok(doc) => {
                self.doc = Some(doc);
                self.sync_text(cx);
                self.notify_user("Repaired. Check the result before saving.", false);
            }
            Err(e) => self.notify_user(format!("Could not repair: {e}"), true),
        }
        cx.notify();
    }

    fn format_doc(&mut self, cx: &mut Context<Self>) {
        if self.doc.is_none() {
            self.notify_user("Fix the JSON syntax first, or use Repair", true);
        } else {
            self.sync_text(cx);
            self.notify_user("Formatted", false);
        }
        cx.notify();
    }

    fn compact_doc(&mut self, cx: &mut Context<Self>) {
        match self.doc.as_ref() {
            Some(doc) => {
                let mut text = doc.to_compact();
                if self.style.final_newline {
                    text.push('\n');
                }
                self.push_text(text, cx);
                self.notify_user("Compacted", false);
            }
            None => self.notify_user("Fix the JSON syntax first, or use Repair", true),
        }
        cx.notify();
    }

    fn sort_all_keys(&mut self, cx: &mut Context<Self>) {
        if self
            .mutate(cx, |doc| {
                doc.sort_keys(true);
                Ok(())
            })
            .is_some()
        {
            self.notify_user("Keys sorted A to Z, recursively", false);
            cx.notify();
        }
    }

    fn sort_all_lists(&mut self, cx: &mut Context<Self>) {
        if self
            .mutate(cx, |doc| {
                doc.sort_arrays(true);
                Ok(())
            })
            .is_some()
        {
            self.notify_user("List items sorted, recursively", false);
            cx.notify();
        }
    }

    // ---- undo and redo ----------------------------------------------------

    /// Steps back through every change made in any view.
    fn undo(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        let done = self.edit_text_quietly(cx, |editor, cx| editor.undo_step(cx));
        if !done {
            self.notify_user("Nothing to undo", false);
            cx.notify();
        }
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        let done = self.edit_text_quietly(cx, |editor, cx| editor.redo_step(cx));
        if !done {
            self.notify_user("Nothing to redo", false);
            cx.notify();
        }
    }

    // ---- tree state -------------------------------------------------------

    fn toggle(&mut self, path: JsonPath, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path);
        }
        cx.notify();
    }

    fn expand_all(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = self.doc.as_ref() {
            self.expanded.extend(doc.container_paths());
        }
        cx.notify();
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.expanded.clear();
        self.expanded.insert(Vec::new());
        cx.notify();
    }

    /// Opens every container above `path`, so its row is shown.
    fn expand_to(&mut self, path: &[usize]) {
        for len in 0..path.len() {
            self.expanded.insert(path[..len].to_vec());
        }
    }

    // ---- selection --------------------------------------------------------

    /// Paths of the rows shown, top to bottom.
    fn visible_paths(&self) -> Vec<JsonPath> {
        match self.mode {
            Mode::Tree => self.tree_rows.iter().map(|r| r.path.clone()).collect(),
            Mode::Table => self.table_rows.iter().map(|&r| vec![r]).collect(),
            Mode::Text => Vec::new(),
        }
    }

    fn row_index_of(&self, path: &[usize]) -> Option<usize> {
        match self.mode {
            Mode::Tree => self.tree_rows.iter().position(|r| r.path == path),
            Mode::Table => match path {
                [row] => self.table_rows.iter().position(|r| r == row),
                _ => None,
            },
            Mode::Text => None,
        }
    }

    fn is_selected(&self, path: &[usize]) -> bool {
        self.selection.iter().any(|p| p == path)
    }

    fn select_only(&mut self, path: JsonPath) {
        self.selection = vec![path.clone()];
        self.cursor = Some(path.clone());
        self.anchor = Some(path);
    }

    /// Selects every row between the anchor and `path`.
    fn select_range_to(&mut self, path: JsonPath) {
        let visible = self.visible_paths();
        let anchor = self.anchor.clone().unwrap_or_else(|| path.clone());
        let a = visible.iter().position(|p| *p == anchor);
        let b = visible.iter().position(|p| *p == path);
        match (a, b) {
            (Some(a), Some(b)) => {
                let (lo, hi) = (a.min(b), a.max(b));
                self.selection = visible[lo..=hi].to_vec();
            }
            _ => self.selection = vec![path.clone()],
        }
        self.cursor = Some(path);
    }

    fn toggle_selected(&mut self, path: JsonPath) {
        if let Some(at) = self.selection.iter().position(|p| *p == path) {
            self.selection.remove(at);
        } else {
            self.selection.push(path.clone());
        }
        self.cursor = Some(path.clone());
        self.anchor = Some(path);
    }

    fn click_node(
        &mut self,
        path: JsonPath,
        modifiers: &Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        window.focus(&self.focus, cx);
        if modifiers.shift {
            self.select_range_to(path);
        } else if is_secondary(modifiers) {
            self.toggle_selected(path);
        } else {
            self.select_only(path);
        }
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let visible = self.visible_paths();
        self.selection = visible
            .into_iter()
            .filter(|p| !p.is_empty() || self.mode == Mode::Table)
            .collect();
        cx.notify();
    }

    /// Moves the cursor by `delta` rows (or to an end), growing the selection with `extend`.
    fn move_cursor(&mut self, target: CursorMove, extend: bool, cx: &mut Context<Self>) {
        let visible = self.visible_paths();
        if visible.is_empty() {
            return;
        }
        let current = self
            .cursor
            .as_ref()
            .and_then(|c| visible.iter().position(|p| p == c));
        let last = visible.len() - 1;
        let next = match (target, current) {
            (CursorMove::By(delta), Some(i)) => {
                (i as isize + delta).clamp(0, last as isize) as usize
            }
            (CursorMove::By(delta), None) => {
                if delta < 0 {
                    last
                } else {
                    0
                }
            }
            (CursorMove::First, _) => 0,
            (CursorMove::Last, _) => last,
        };
        let path = visible[next].clone();
        if extend {
            self.select_range_to(path.clone());
        } else {
            self.select_only(path.clone());
        }
        self.scroll_to(next);
        cx.notify();
    }

    fn scroll_to(&self, row: usize) {
        match self.mode {
            Mode::Tree => self.tree_scroll.scroll_to_item(row, ScrollStrategy::Top),
            Mode::Table => self.table_scroll.scroll_to_item(row, ScrollStrategy::Top),
            Mode::Text => {}
        }
    }

    // ---- keyboard ---------------------------------------------------------

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        if self.dialog.is_some() {
            if key == "escape" {
                self.close_dialog(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.menu.is_some() {
            if key == "escape" {
                self.menu = None;
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        // Inside Text the editor owns the keys, and an open input (an edit
        // or the search field) keeps its own.
        if self.mode == Mode::Text || self.edit.is_some() || !self.focus.is_focused(window) {
            return;
        }
        let modifiers = keystroke.modifiers;
        if modifiers.alt || modifiers.function {
            return;
        }
        let shift = modifiers.shift;
        let mut handled = true;
        if is_secondary(&modifiers) {
            match (key, shift) {
                ("z", false) => self.undo(cx),
                ("z", true) => self.redo(cx),
                ("y", false) if Os::current() != Os::Mac => self.redo(cx),
                ("c", _) => self.copy_selection(false, cx),
                ("x", _) => self.copy_selection(true, cx),
                ("v", _) => self.paste_clipboard(window, cx),
                ("d", _) => self.duplicate_selection(cx),
                ("a", _) => self.select_all(cx),
                _ => handled = false,
            }
        } else if modifiers.platform || modifiers.control {
            return;
        } else {
            match key {
                "up" => self.move_cursor(CursorMove::By(-1), shift, cx),
                "down" => self.move_cursor(CursorMove::By(1), shift, cx),
                "pageup" => self.move_cursor(CursorMove::By(-12), shift, cx),
                "pagedown" => self.move_cursor(CursorMove::By(12), shift, cx),
                "home" => self.move_cursor(CursorMove::First, shift, cx),
                "end" => self.move_cursor(CursorMove::Last, shift, cx),
                "left" => self.key_left(cx),
                "right" => self.key_right(cx),
                "space" => {
                    if let Some(path) = self.cursor.clone() {
                        if self
                            .doc
                            .as_ref()
                            .and_then(|d| d.get(&path))
                            .is_some_and(Value::is_container)
                        {
                            self.toggle(path, cx);
                        }
                    }
                }
                "enter" => self.key_enter(window, cx),
                "f2" => {
                    if let Some(path) = self.cursor.clone() {
                        self.begin_key_edit(path, window, cx);
                    }
                }
                "delete" | "backspace" => self.delete_selection(cx),
                "escape" => {
                    self.selection.clear();
                    cx.notify();
                }
                _ => handled = false,
            }
        }
        if handled {
            cx.stop_propagation();
        }
    }

    fn key_left(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Tree {
            return;
        }
        let Some(path) = self.cursor.clone() else {
            return;
        };
        let open = self.tree_rows.iter().any(|r| r.path == path && r.open);
        if open && !self.query_active() {
            self.expanded.remove(&path);
            cx.notify();
        } else if let Some((_, parent)) = path.split_last() {
            self.select_only(parent.to_vec());
            if let Some(ix) = self.row_index_of(parent) {
                self.scroll_to(ix);
            }
            cx.notify();
        }
    }

    fn key_right(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Tree {
            return;
        }
        let Some(path) = self.cursor.clone() else {
            self.move_cursor(CursorMove::First, false, cx);
            return;
        };
        let Some(row) = self.tree_rows.iter().find(|r| r.path == path) else {
            return;
        };
        if row.is_container() && !row.open {
            self.expanded.insert(path);
            cx.notify();
        } else if row.open {
            self.move_cursor(CursorMove::By(1), false, cx);
        }
    }

    fn key_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.cursor.clone() else {
            return;
        };
        let is_container = self
            .doc
            .as_ref()
            .and_then(|d| d.get(&path))
            .is_some_and(Value::is_container);
        match (self.mode, is_container) {
            (Mode::Tree, true) => self.toggle(path, cx),
            (Mode::Tree, false) => self.begin_value_edit(path, window, cx),
            _ => {}
        }
    }

    fn query_active(&self) -> bool {
        !self.query.is_empty()
    }

    // ---- structure edits --------------------------------------------------

    fn targets(&self) -> Vec<JsonPath> {
        let mut paths = top_level_paths(&self.selection);
        if paths.is_empty() {
            if let Some(cursor) = self.cursor.clone() {
                paths.push(cursor);
            }
        }
        paths
    }

    fn add_child(&mut self, parent: JsonPath, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self
            .doc
            .as_ref()
            .and_then(|d| d.get(&parent))
            .map(|v| v.kind());
        match kind {
            Some(Kind::Object) => {
                let added = self.mutate(cx, |doc| {
                    let count = doc.child_count_at(&parent);
                    let key = match doc.get(&parent) {
                        Some(Value::Object(entries)) => unique_key(entries, "key"),
                        _ => return Err("Keys can only be added to an object".to_string()),
                    };
                    let path = doc.insert_entry(&parent, count, &key, Value::Null)?;
                    Ok((path, key))
                });
                if let Some((path, key)) = added {
                    self.expanded.insert(parent);
                    self.select_only(path.clone());
                    self.start_edit(EditTarget::Key(path), &key, window, cx);
                }
            }
            Some(Kind::Array) => {
                let added = self.mutate(cx, |doc| {
                    let count = doc.child_count_at(&parent);
                    doc.insert_item(&parent, count, Value::Null)
                });
                if let Some(path) = added {
                    self.expanded.insert(parent);
                    self.select_only(path.clone());
                    self.start_edit(EditTarget::Value(path), "null", window, cx);
                }
            }
            _ => self.notify_user("Items can only be added to a list or an object", true),
        }
        cx.notify();
    }

    /// Adds a new empty value, object or list at the cursor: inside it when it
    /// is a list or an object, otherwise right after it.
    fn insert_new(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.cursor.clone().unwrap_or_default();
        let value = match kind {
            Kind::Object => Value::Object(Vec::new()),
            Kind::Array => Value::Array(Vec::new()),
            _ => Value::Null,
        };
        let added = self.mutate(cx, |doc| doc.insert_near(&target, value));
        if let Some((path, key)) = added {
            self.expand_to(&path);
            self.select_only(path.clone());
            match (key, kind) {
                (Some(key), _) => self.start_edit(EditTarget::Key(path), &key, window, cx),
                (None, Kind::Null) => self.start_edit(EditTarget::Value(path), "null", window, cx),
                _ => {}
            }
        }
        cx.notify();
    }

    fn insert_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let added = self.mutate(cx, |doc| {
            doc.insert_item(&[], index, Value::Object(Vec::new()))
        });
        if let Some(path) = added {
            self.select_only(path);
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn duplicate_node(&mut self, path: JsonPath, cx: &mut Context<Self>) {
        self.edit = None;
        if let Some(copy) = self.mutate(cx, |doc| doc.duplicate(&path)) {
            self.select_only(copy);
        }
    }

    fn duplicate_selection(&mut self, cx: &mut Context<Self>) {
        let paths = self.targets();
        if paths.is_empty() {
            return;
        }
        self.edit = None;
        if let Some(copies) = self.mutate(cx, |doc| doc.duplicate_many(&paths)) {
            self.cursor = copies.last().cloned();
            self.anchor = copies.first().cloned();
            self.selection = copies;
            cx.notify();
        }
    }

    fn delete_node(&mut self, path: JsonPath, cx: &mut Context<Self>) {
        self.edit = None;
        self.mutate(cx, |doc| doc.delete(&path).map(|_| ()));
    }

    fn delete_selection(&mut self, cx: &mut Context<Self>) {
        let paths = self.targets();
        if paths.is_empty() {
            return;
        }
        self.edit = None;
        let cursor_row = self.cursor.as_ref().and_then(|c| self.row_index_of(c));
        if self.mutate(cx, |doc| doc.remove_many(&paths)).is_some() {
            // Keep the cursor near where it was, so Delete can be pressed again.
            if let Some(row) = cursor_row {
                self.cursor_near(row);
            }
            cx.notify();
        }
    }

    /// Puts the cursor on the row at (or just above) the old row number.
    fn cursor_near(&mut self, row: usize) {
        let count = match (self.mode, self.doc.as_ref()) {
            (Mode::Table, Some(doc)) => doc.child_count(),
            _ => 0,
        };
        if self.mode == Mode::Table && count > 0 {
            self.select_only(vec![row.min(count - 1)]);
        }
    }

    fn copy_selection(&mut self, cut: bool, cx: &mut Context<Self>) {
        let paths = self.targets();
        let entries = match self.doc.as_ref() {
            Some(doc) => doc.clip_entries(&paths),
            None => return,
        };
        if entries.is_empty() {
            return;
        }
        let text = clip_text(&entries, &self.style.indent);
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let count = entries.len();
        self.clip = Some((text, entries));
        if cut {
            self.delete_selection(cx);
        } else {
            let what = if count == 1 { "1 item" } else { "items" };
            self.notify_user(
                if count == 1 {
                    format!("Copied {what}")
                } else {
                    format!("Copied {count} {what}")
                },
                false,
            );
            cx.notify();
        }
    }

    fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.notify_user("The clipboard has no text", true);
            cx.notify();
            return;
        };
        if text.trim().is_empty() {
            self.notify_user("The clipboard has no text", true);
            cx.notify();
            return;
        }
        let entries = match &self.clip {
            Some((copied, entries)) if *copied == text => entries.clone(),
            _ => vec![(None, parse_clip(&text))],
        };
        let target = if self.mode == Mode::Table {
            Vec::new()
        } else {
            self.cursor.clone().unwrap_or_default()
        };
        let pasted = self.mutate(cx, |doc| doc.paste_entries(&target, entries));
        if let Some(paths) = pasted {
            self.expand_to(&target);
            self.expanded.insert(target);
            if let Some(first) = paths.first() {
                self.expand_to(first);
                self.anchor = Some(first.clone());
            }
            self.cursor = paths.last().cloned();
            self.selection = paths;
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn convert_node(&mut self, path: JsonPath, to: ConvertTo, cx: &mut Context<Self>) {
        if self.mutate(cx, |doc| doc.convert_node(&path, to)).is_some() {
            self.select_only(path);
        }
    }

    fn extract_node(&mut self, path: JsonPath, cx: &mut Context<Self>) {
        let value = self.doc.as_ref().and_then(|d| d.get(&path)).cloned();
        let Some(value) = value else {
            return;
        };
        if self.mutate(cx, |doc| doc.set(&[], value)).is_some() {
            self.expanded.clear();
            self.expanded.insert(Vec::new());
            self.notify_user("Extracted: the file now holds only that value", false);
        }
    }

    fn toggle_bool(&mut self, path: JsonPath, cx: &mut Context<Self>) {
        let current = match self.doc.as_ref().and_then(|d| d.get(&path)) {
            Some(Value::Bool(b)) => *b,
            _ => return,
        };
        self.mutate(cx, |doc| doc.set(&path, Value::Bool(!current)));
    }

    fn drop_nodes(
        &mut self,
        dragged: &DragNodes,
        target: JsonPath,
        slot: DropSlot,
        cx: &mut Context<Self>,
    ) {
        self.drop_target = None;
        let count = self
            .doc
            .as_ref()
            .map(|d| d.child_count_at(&target))
            .unwrap_or(0);
        let Some((parent, index)) = drop_destination(&target, slot, count) else {
            return;
        };
        let moved = self.mutate(cx, |doc| doc.move_nodes(&dragged.paths, &parent, index));
        if let Some(paths) = moved {
            self.expanded.insert(parent);
            for path in &paths {
                self.expand_to(path);
            }
            self.cursor = paths.last().cloned();
            self.anchor = paths.first().cloned();
            self.selection = paths;
        }
        cx.notify();
    }

    fn sort_by_column(&mut self, column: usize, cx: &mut Context<Self>) {
        let Some(path) = self.table_cols.get(column).map(|c| c.path.clone()) else {
            return;
        };
        let descending = matches!(&self.table_sort, Some((p, false)) if *p == path);
        if self
            .mutate(cx, |doc| doc.sort_rows_by(&path, descending))
            .is_some()
        {
            self.table_sort = Some((path, descending));
            cx.notify();
        }
    }

    // ---- context menu -----------------------------------------------------

    fn menu_entries(&self, path: &[usize]) -> Vec<MenuEntry> {
        let Some(doc) = self.doc.as_ref() else {
            return Vec::new();
        };
        let Some(value) = doc.get(path) else {
            return Vec::new();
        };
        let is_root = path.is_empty();
        let mut out: Vec<MenuEntry> = Vec::new();
        let sep = |out: &mut Vec<MenuEntry>| {
            if out.last().is_some_and(|e| e.cmd.is_some()) {
                out.push(MenuEntry::separator());
            }
        };
        if self.mode == Mode::Table {
            out.push(MenuEntry::item(MenuCmd::InsertRowAbove, "Insert row above"));
            out.push(MenuEntry::item(MenuCmd::InsertRowBelow, "Insert row below"));
            out.push(MenuEntry::item(MenuCmd::Duplicate, "Duplicate"));
            sep(&mut out);
            out.push(MenuEntry::item(MenuCmd::Cut, "Cut"));
            out.push(MenuEntry::item(MenuCmd::Copy, "Copy"));
            out.push(MenuEntry::item(MenuCmd::Paste, "Paste"));
            sep(&mut out);
            out.push(MenuEntry {
                danger: true,
                ..MenuEntry::item(MenuCmd::Remove, "Remove")
            });
            return out;
        }
        if doc.key_at(path).is_some() {
            out.push(MenuEntry::item(MenuCmd::EditKey, "Edit key"));
        }
        if !value.is_container() {
            out.push(MenuEntry::item(MenuCmd::EditValue, "Edit value"));
        }
        if !is_root {
            out.push(MenuEntry::item(MenuCmd::Duplicate, "Duplicate"));
        }
        sep(&mut out);
        if !is_root {
            out.push(MenuEntry::item(MenuCmd::Cut, "Cut"));
        }
        out.push(MenuEntry::item(MenuCmd::Copy, "Copy"));
        out.push(MenuEntry::item(MenuCmd::Paste, "Paste"));
        sep(&mut out);
        if value.is_container() {
            out.push(MenuEntry::item(MenuCmd::InsertValue, "Add value"));
            out.push(MenuEntry::item(MenuCmd::InsertObject, "Add object"));
            out.push(MenuEntry::item(MenuCmd::InsertArray, "Add list"));
        } else if !is_root {
            out.push(MenuEntry::item(MenuCmd::InsertValue, "Insert value after"));
            out.push(MenuEntry::item(
                MenuCmd::InsertObject,
                "Insert object after",
            ));
            out.push(MenuEntry::item(MenuCmd::InsertArray, "Insert list after"));
        }
        sep(&mut out);
        for (to, cmd, label) in [
            (ConvertTo::Object, MenuCmd::ToObject, "Convert to object"),
            (ConvertTo::Array, MenuCmd::ToArray, "Convert to list"),
            (ConvertTo::Value, MenuCmd::ToValue, "Convert to value"),
        ] {
            if doc.can_convert(path, to) {
                out.push(MenuEntry::item(cmd, label));
            }
        }
        sep(&mut out);
        if value.is_container() {
            out.push(MenuEntry::item(MenuCmd::Sort, "Sort…"));
            out.push(MenuEntry::item(MenuCmd::Transform, "Transform…"));
        }
        if value.is_container() && !is_root {
            out.push(MenuEntry::item(MenuCmd::Extract, "Extract"));
        }
        if !is_root {
            sep(&mut out);
            out.push(MenuEntry {
                danger: true,
                ..MenuEntry::item(MenuCmd::Remove, "Remove")
            });
        }
        while out.last().is_some_and(|e| e.cmd.is_none()) {
            out.pop();
        }
        out
    }

    fn open_menu(
        &mut self,
        path: JsonPath,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        self.edit = None;
        if !self.is_selected(&path) {
            self.select_only(path.clone());
        } else {
            self.cursor = Some(path.clone());
        }
        let entries = self.menu_entries(&path);
        self.menu = if entries.is_empty() {
            None
        } else {
            Some(ContextMenu { position, entries })
        };
        cx.notify();
    }

    fn run_menu(&mut self, cmd: MenuCmd, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let path = self.cursor.clone().unwrap_or_default();
        match cmd {
            MenuCmd::EditKey => self.begin_key_edit(path, window, cx),
            MenuCmd::EditValue => self.begin_value_edit(path, window, cx),
            MenuCmd::Duplicate => self.duplicate_selection(cx),
            MenuCmd::Cut => self.copy_selection(true, cx),
            MenuCmd::Copy => self.copy_selection(false, cx),
            MenuCmd::Paste => self.paste_clipboard(window, cx),
            MenuCmd::InsertValue => self.insert_new(Kind::Null, window, cx),
            MenuCmd::InsertObject => self.insert_new(Kind::Object, window, cx),
            MenuCmd::InsertArray => self.insert_new(Kind::Array, window, cx),
            MenuCmd::InsertRowAbove => {
                let row = path.first().copied().unwrap_or(0);
                self.insert_row(row, window, cx);
            }
            MenuCmd::InsertRowBelow => {
                let row = path.first().map(|r| r + 1).unwrap_or(0);
                self.insert_row(row, window, cx);
            }
            MenuCmd::ToObject => self.convert_node(path, ConvertTo::Object, cx),
            MenuCmd::ToArray => self.convert_node(path, ConvertTo::Array, cx),
            MenuCmd::ToValue => self.convert_node(path, ConvertTo::Value, cx),
            MenuCmd::Sort => self.open_sort_dialog(path, cx),
            MenuCmd::Transform => self.open_transform_dialog(path, window, cx),
            MenuCmd::Extract => self.extract_node(path, cx),
            MenuCmd::Remove => self.delete_selection(cx),
        }
        cx.notify();
    }

    // ---- inline editing ---------------------------------------------------

    fn begin_value_edit(&mut self, path: JsonPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(value) = self.doc.as_ref().and_then(|d| d.get(&path)) else {
            return;
        };
        if value.is_container() {
            return;
        }
        let initial = value.to_compact();
        self.start_edit(EditTarget::Value(path), &initial, window, cx);
    }

    fn begin_key_edit(&mut self, path: JsonPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self
            .doc
            .as_ref()
            .and_then(|d| d.key_at(&path))
            .map(str::to_string)
        else {
            return;
        };
        self.start_edit(EditTarget::Key(path), &key, window, cx);
    }

    fn begin_cell_edit(
        &mut self,
        row: usize,
        column: Column,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = self
            .doc
            .as_ref()
            .and_then(|d| d.get(&[row]))
            .and_then(|item| column.cell(item))
            .map(|v| v.to_compact())
            .unwrap_or_default();
        self.start_edit(EditTarget::Cell { row, column }, &initial, window, cx);
    }

    fn start_edit(
        &mut self,
        target: EditTarget,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        let theme_name = self.theme_name.clone();
        let input = cx.new(|cx| {
            let mut editor = Editor::new(true, cx).with_padding(4.0, 0.0);
            editor.theme_name = theme_name;
            editor
        });
        let initial = initial.to_string();
        let weak_submit = cx.weak_entity();
        let weak_cancel = weak_submit.clone();
        input.update(cx, |editor, cx| {
            editor.set_text(&initial, cx);
            editor.select(0..initial.len(), cx);
            // Enter and Escape arrive inside the editor's own update, so the
            // edit is committed or dropped on a deferred turn.
            editor.on_submit = Some(Box::new(move |cx: &mut App| {
                let weak = weak_submit.clone();
                cx.defer(move |cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.commit_edit(cx);
                        this.refocus_after_edit(cx);
                    });
                });
            }));
            editor.on_cancel = Some(Box::new(move |cx: &mut App| {
                let weak = weak_cancel.clone();
                cx.defer(move |cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.cancel_edit(cx);
                        this.refocus_after_edit(cx);
                    });
                });
            }));
        });
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.edit = Some(Edit { target, input });
        self.edit_window = Some(window.window_handle());
        cx.notify();
    }

    /// Moves keyboard focus back to the view once an edit has ended. A commit
    /// that was refused keeps its input, and so keeps focus.
    fn refocus_after_edit(&mut self, cx: &mut Context<Self>) {
        if self.edit.is_some() {
            return;
        }
        if let Some(handle) = self.edit_window {
            let focus = self.focus.clone();
            let _ = handle.update(cx, |_, window, cx| window.focus(&focus, cx));
        }
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        cx.notify();
    }

    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.take() else {
            return;
        };
        let text = edit.input.read(cx).text().to_string();
        if text.trim().is_empty() {
            cx.notify();
            return;
        }
        let selection = self.selection.clone();
        let cursor = self.cursor.clone();
        let mut changed = false;
        match edit.target.clone() {
            EditTarget::Key(path) => {
                let current = self
                    .doc
                    .as_ref()
                    .and_then(|d| d.key_at(&path))
                    .map(str::to_string);
                if current.as_deref() != Some(text.as_str()) {
                    changed = self
                        .mutate(cx, |doc| doc.rename_key(&path, &text))
                        .is_some();
                }
            }
            EditTarget::Value(path) => match parse_value_text(&text) {
                Ok(value) => {
                    changed = self.mutate(cx, |doc| doc.set(&path, value)).is_some();
                }
                Err(message) => {
                    self.edit = Some(edit);
                    self.notify_user(message, true);
                }
            },
            EditTarget::Cell { row, column } => match parse_value_text(&text) {
                Ok(value) => {
                    changed = self
                        .mutate(cx, |doc| set_cell(doc, row, &column, value))
                        .is_some();
                }
                Err(message) => {
                    self.edit = Some(edit);
                    self.notify_user(message, true);
                }
            },
        }
        if changed {
            self.selection = selection;
            self.cursor = cursor;
        }
        cx.notify();
    }

    // ---- search -----------------------------------------------------------

    /// Paths (tree) or `[row]` (table) of the matches in the rows shown.
    fn hit_paths(&self) -> Vec<JsonPath> {
        match self.mode {
            Mode::Tree => self
                .tree_rows
                .iter()
                .filter(|r| r.matched)
                .map(|r| r.path.clone())
                .collect(),
            Mode::Table => self.table_rows.iter().map(|&r| vec![r]).collect(),
            Mode::Text => Vec::new(),
        }
    }

    /// Moves to the next (or previous) match and shows it.
    fn step_hit(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            return;
        }
        if self.mode == Mode::Text {
            let ranges = self.text_editor.read(cx).find_ranges(&self.query);
            if ranges.is_empty() {
                self.search_hits = 0;
                cx.notify();
                return;
            }
            let n = ranges.len();
            self.search_active = if forward {
                (self.search_active + 1) % n
            } else {
                (self.search_active + n - 1) % n
            };
            let active = ranges[self.search_active].clone();
            self.search_hits = n;
            self.text_editor.update(cx, |editor, cx| {
                editor.set_search(ranges, Some(active.clone()), cx);
                editor.select(active, cx);
            });
            cx.notify();
            return;
        }
        let hits = self.hit_paths();
        if hits.is_empty() {
            return;
        }
        let n = hits.len();
        self.search_active = if forward {
            (self.search_active + 1) % n
        } else {
            (self.search_active + n - 1) % n
        };
        let path = hits[self.search_active].clone();
        self.select_only(path.clone());
        if let Some(ix) = self.row_index_of(&path) {
            self.scroll_to(ix);
        }
        cx.notify();
    }

    fn replace_current(&mut self, cx: &mut Context<Self>) {
        let find = self.query.clone();
        if find.is_empty() {
            return;
        }
        let with = self.replace_editor.read(cx).text().to_string();
        if self.mode == Mode::Text {
            let ranges = self.text_editor.read(cx).find_ranges(&find);
            let Some(range) = ranges
                .get(self.search_active.min(ranges.len().saturating_sub(1)))
                .cloned()
            else {
                return;
            };
            self.edit_text_quietly(cx, |editor, cx| {
                editor.replace_at(range, &with, cx);
                true
            });
            return;
        }
        let hits = self.hit_paths();
        let Some(path) = hits
            .get(self.search_active.min(hits.len().saturating_sub(1)))
            .cloned()
        else {
            return;
        };
        let only = if self.mode == Mode::Table {
            None
        } else {
            Some(path.clone())
        };
        // In the table a hit is a whole row.
        let replaced = if self.mode == Mode::Table {
            self.mutate(cx, |doc| {
                Ok(match doc.get_mut(&path) {
                    Some(row) => row.replace_text(&find, &with, None),
                    None => 0,
                })
            })
        } else {
            self.mutate(cx, |doc| {
                Ok(doc.replace_text(&find, &with, only.as_deref()))
            })
        };
        self.report_replaced(replaced);
        cx.notify();
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let find = self.query.clone();
        if find.is_empty() {
            return;
        }
        let with = self.replace_editor.read(cx).text().to_string();
        if self.mode == Mode::Text {
            let n = std::cell::Cell::new(0);
            let find_ref = &find;
            let with_ref = &with;
            self.edit_text_quietly(cx, |editor, cx| {
                n.set(editor.replace_all_matches(find_ref, with_ref, cx));
                n.get() > 0
            });
            self.report_replaced(Some(n.get()));
            cx.notify();
            return;
        }
        let replaced = self.mutate(cx, |doc| Ok(doc.replace_text(&find, &with, None)));
        self.report_replaced(replaced);
        cx.notify();
    }

    fn report_replaced(&mut self, count: Option<usize>) {
        match count {
            Some(0) => self.notify_user("Nothing was replaced", true),
            Some(n) => self.notify_user(
                format!(
                    "Replaced in {n} {}",
                    if n == 1 { "place" } else { "places" }
                ),
                false,
            ),
            None => {}
        }
    }

    // ---- dialogs ----------------------------------------------------------

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn open_sort_dialog(&mut self, path: JsonPath, cx: &mut Context<Self>) {
        let Some(value) = self.doc.as_ref().and_then(|d| d.get(&path)) else {
            return;
        };
        let is_list = matches!(value, Value::Array(_));
        let fields = if is_list {
            item_fields(value)
        } else {
            Vec::new()
        };
        self.dialog = Some(Dialog::Sort(SortDialog {
            path,
            is_list,
            fields,
            property: String::new(),
            descending: false,
        }));
        cx.notify();
    }

    fn apply_sort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Sort(dialog)) = self.dialog.take() else {
            return;
        };
        let spec = SortSpec {
            property: dialog.property.clone(),
            descending: dialog.descending,
        };
        let path = dialog.path.clone();
        if self.mutate(cx, |doc| doc.sort_node(&path, &spec)).is_some() {
            self.notify_user("Sorted", false);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }
}

#[derive(Clone, Copy, Debug)]
enum CursorMove {
    By(isize),
    First,
    Last,
}

// ---------------------------------------------------------------------------
// Rows and rendering
// ---------------------------------------------------------------------------

impl JsonView {
    // ---- derived rows ---------------------------------------------------

    fn refresh_tree(&mut self) {
        let mut rows = Vec::new();
        let mut hits = 0;
        let query = self.query.to_lowercase();
        let filter = if query.is_empty() {
            None
        } else {
            Some(query.as_str())
        };
        if let Some(doc) = self.doc.as_ref() {
            let mut path = Vec::new();
            walk_rows(
                doc,
                &self.expanded,
                &mut path,
                0,
                None,
                None,
                filter,
                &mut rows,
                &mut hits,
            );
        }
        self.tree_rows = rows;
        self.search_hits = hits;
        if hits > 0 {
            self.search_active = self.search_active.min(hits - 1);
        }
    }

    fn refresh_table(&mut self) {
        self.table_cols.clear();
        self.table_widths.clear();
        self.table_rows.clear();
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        let Ok(columns) = table_columns(doc) else {
            return;
        };
        let Value::Array(items) = doc else {
            return;
        };
        let query = self.query.to_lowercase();
        self.table_rows = (0..items.len())
            .filter(|&i| query.is_empty() || items[i].to_compact().to_lowercase().contains(&query))
            .collect();
        self.search_hits = self.table_rows.len();
        if self.search_hits > 0 {
            self.search_active = self.search_active.min(self.search_hits - 1);
        }
        self.table_widths = columns
            .iter()
            .map(|column| {
                let mut chars = column.label().chars().count().max(4);
                for item in items.iter().take(200) {
                    if let Some(cell) = column.cell(item) {
                        let shown = match cell {
                            Value::String(s) => s.chars().count() + 2,
                            Value::Array(_) | Value::Object(_) => 12,
                            other => other.to_compact().chars().count(),
                        };
                        chars = chars.max(shown);
                    }
                }
                (chars as f32 * 7.4 + 28.0).clamp(MIN_COL_W, MAX_COL_W)
            })
            .collect();
        self.table_cols = columns;
    }

    fn table_error(&self) -> Option<String> {
        self.doc.as_ref().and_then(|doc| table_columns(doc).err())
    }

    // ---- rendering ------------------------------------------------------

    fn tree_rows_for(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = Theme::for_name(&self.theme_name, window.appearance());
        let start = range.start;
        let dragging = cx.has_active_drag();
        let rows: Vec<TreeRow> = self
            .tree_rows
            .get(range)
            .map(|r| r.to_vec())
            .unwrap_or_default();
        let mut out = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            out.push(self.tree_row_element(start + i, row, &theme, dragging, cx));
        }
        out
    }

    fn table_rows_for(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = Theme::for_name(&self.theme_name, window.appearance());
        let start = range.start;
        let dragging = cx.has_active_drag();
        let indices: Vec<usize> = self
            .table_rows
            .get(range)
            .map(|r| r.to_vec())
            .unwrap_or_default();
        let mut out = Vec::with_capacity(indices.len());
        for (i, row) in indices.into_iter().enumerate() {
            out.push(self.table_row_element(start + i, row, &theme, dragging, cx));
        }
        out
    }

    fn edit_input_for(&self, predicate: impl Fn(&EditTarget) -> bool) -> Option<Entity<Editor>> {
        self.edit
            .as_ref()
            .filter(|e| predicate(&e.target))
            .map(|e| e.input.clone())
    }

    /// The drag payload for a row: the whole selection when the row is part
    /// of it, else just the row.
    fn drag_payload(&self, path: &[usize], label: Option<&str>) -> DragNodes {
        let paths = if self.is_selected(path) && self.selection.len() > 1 {
            top_level_paths(&self.selection)
        } else {
            vec![path.to_vec()]
        };
        let label = if paths.len() > 1 {
            format!("{} items", paths.len())
        } else {
            label.unwrap_or("value").to_string()
        };
        DragNodes { paths, label }
    }

    fn tree_row_element(
        &self,
        ix: usize,
        row: &TreeRow,
        theme: &Theme,
        dragging: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = row.path.clone();
        let is_root = path.is_empty();
        let container = row.is_container();
        let selected = self.is_selected(&path);
        let drop = self
            .drop_target
            .as_ref()
            .filter(|t| dragging && t.path == path)
            .map(|t| t.slot);
        let key_input = self.edit_input_for(|t| matches!(t, EditTarget::Key(p) if *p == path));
        let value_input = self.edit_input_for(|t| matches!(t, EditTarget::Value(p) if *p == path));

        let toggle = {
            let p = path.clone();
            div()
                .id(("tree-toggle", ix))
                .w(px(14.0))
                .flex_shrink_0()
                .text_color(theme.muted)
                .children(container.then(|| {
                    let name = if row.open {
                        "arrow-down01"
                    } else {
                        "arrow-right01"
                    };
                    app_icon::icon(name, 12.0).text_color(theme.muted)
                }))
                .when(container, |el| {
                    el.cursor(CursorStyle::PointingHand).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.toggle(p.clone(), cx)
                        },
                    ))
                })
        };

        let key_cell: AnyElement = match key_input {
            Some(input) => div()
                .w(px(180.0))
                .h(px(24.0))
                .flex_shrink_0()
                .overflow_hidden()
                .rounded(px(4.0))
                .border_1()
                .border_color(theme.accent)
                .bg(theme.bg)
                .child(input)
                .into_any_element(),
            None => {
                let label = row.label.clone().unwrap_or_default();
                let editable = !is_root && !row.is_index;
                let colour = if row.is_index {
                    theme.muted
                } else {
                    theme.accent
                };
                let p = path.clone();
                div()
                    .id(("tree-key", ix))
                    .max_w(px(180.0))
                    .flex_shrink_0()
                    .truncate()
                    .text_color(colour)
                    .child(label)
                    .when(editable, |el| {
                        el.cursor(CursorStyle::IBeam).on_click(cx.listener(
                            move |this, ev: &ClickEvent, window, cx| {
                                if ev.click_count() >= 2 {
                                    cx.stop_propagation();
                                    this.begin_key_edit(p.clone(), window, cx);
                                }
                            },
                        ))
                    })
                    .into_any_element()
            }
        };

        let has_label = row.label.is_some();
        let colon = div()
            .flex_shrink_0()
            .text_color(theme.muted)
            .child(if has_label { ":" } else { "" });

        let key_group = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .max_w(px(200.0))
            .child(key_cell)
            .child(colon);

        let value_cell: AnyElement = match value_input {
            Some(input) => div()
                .flex_1()
                .min_w(px(0.0))
                .h(px(24.0))
                .overflow_hidden()
                .rounded(px(4.0))
                .border_1()
                .border_color(theme.accent)
                .bg(theme.bg)
                .child(input)
                .into_any_element(),
            None => {
                let p = path.clone();
                let p_bool = path.clone();
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .overflow_hidden()
                    .when(row.kind == Kind::Bool, |el| {
                        el.child(
                            div()
                                .id(("tree-bool", ix))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(if row.flag { theme.accent } else { theme.border })
                                .when(row.flag, |b| b.bg(theme.accent))
                                .cursor(CursorStyle::PointingHand)
                                .children(
                                    row.flag.then(|| {
                                        app_icon::icon("tick02", 10.0).text_color(theme.bg)
                                    }),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_bool(p_bool.clone(), cx);
                                })),
                        )
                    })
                    .children(row.colour.map(|(r, g, b)| {
                        div()
                            .flex_shrink_0()
                            .w(px(12.0))
                            .h(px(12.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(rgb((u32::from(r) << 16)
                                | (u32::from(g) << 8)
                                | u32::from(b)))
                    }))
                    .child(
                        div()
                            .id(("tree-value", ix))
                            .min_w(px(0.0))
                            .truncate()
                            .text_color(value_colour(row.kind, theme))
                            .child(row.preview.clone())
                            .when(!container, |el| {
                                let p = p.clone();
                                el.cursor(CursorStyle::IBeam).on_click(cx.listener(
                                    move |this, ev: &ClickEvent, window, cx| {
                                        if ev.click_count() >= 2 {
                                            cx.stop_propagation();
                                            this.begin_value_edit(p.clone(), window, cx);
                                        }
                                    },
                                ))
                            })
                            .when(container, |el| {
                                el.cursor(CursorStyle::PointingHand).on_click(cx.listener(
                                    move |this, ev: &ClickEvent, _, cx| {
                                        if ev.click_count() >= 2 {
                                            cx.stop_propagation();
                                            this.toggle(p.clone(), cx);
                                        }
                                    },
                                ))
                            }),
                    )
                    .children(row.stamp.clone().map(|stamp| {
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .child(format!("({stamp})"))
                    }))
                    .into_any_element()
            }
        };

        let p_add = row.path.clone();
        let p_dup = row.path.clone();
        let p_del = row.path.clone();
        let p_edit = row.path.clone();
        let p_more = row.path.clone();
        let actions =
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .children(row.url.clone().map(|url| {
                    icon_button(theme, ("tree-open", ix), "external-link").on_click(cx.listener(
                        move |_, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            cx.open_url(&url);
                        },
                    ))
                }))
                .when(container, |el| {
                    el.child(icon_button(theme, ("tree-add", ix), "plus-sign").on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.add_child(p_add.clone(), window, cx)
                        }),
                    ))
                })
                .when(!container, |el| {
                    el.child(
                        icon_button(theme, ("tree-edit", ix), "pencil-edit01").on_click(
                            cx.listener(move |this, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.begin_value_edit(p_edit.clone(), window, cx)
                            }),
                        ),
                    )
                })
                .when(!is_root, |el| {
                    el.child(
                        icon_button(theme, ("tree-dup", ix), "copy01").on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.duplicate_node(p_dup.clone(), cx)
                            },
                        )),
                    )
                    .child(
                        icon_button(theme, ("tree-del", ix), "trash").on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.delete_node(p_del.clone(), cx)
                            },
                        )),
                    )
                })
                .child(
                    icon_button(theme, ("tree-more", ix), "more-horizontal").on_click(cx.listener(
                        move |this, ev: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_menu(p_more.clone(), ev.position(), window, cx)
                        },
                    )),
                );

        let p_click = path.clone();
        let p_menu = path.clone();
        let p_move = path.clone();
        let p_drop = path.clone();
        let drag = (!is_root).then(|| self.drag_payload(&path, row.label.as_deref()));
        let ghost_theme = *theme;
        div()
            .id(("tree-row", ix))
            .h(px(ROW_H))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .pl(px(8.0 + row.depth as f32 * INDENT_W))
            .pr_2()
            .font_family(mono_font())
            .text_size(px(13.0))
            .when(row.matched, |el| el.bg(theme.accent_soft))
            .when(selected, |el| el.bg(theme.selection))
            .hover(|s| s.bg(theme.hover))
            .when(drop == Some(DropSlot::Before), |el| {
                el.border_t_2().border_color(theme.accent)
            })
            .when(drop == Some(DropSlot::After), |el| {
                el.border_b_2().border_color(theme.accent)
            })
            .when(drop == Some(DropSlot::Into), |el| {
                el.bg(theme.accent_soft)
                    .border_1()
                    .border_color(theme.accent)
            })
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.click_node(p_click.clone(), &ev.modifiers(), window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.open_menu(p_menu.clone(), ev.position, window, cx);
                }),
            )
            .when_some(drag, |el, payload| {
                el.on_drag(payload, move |drag: &DragNodes, _offset, _window, cx| {
                    let label = SharedString::from(drag.label.clone());
                    let theme = ghost_theme;
                    cx.new(|_| DragGhost { label, theme })
                })
            })
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<DragNodes>, _window, cx| {
                    let dragged = event.drag(cx).clone();
                    this.hover_drop(&p_move, container, &dragged, event, cx);
                },
            ))
            .on_drop(cx.listener(move |this, dragged: &DragNodes, _, cx| {
                let slot = this
                    .drop_target
                    .as_ref()
                    .filter(|t| t.path == p_drop)
                    .map(|t| t.slot)
                    .unwrap_or(if container {
                        DropSlot::Into
                    } else {
                        DropSlot::After
                    });
                this.drop_nodes(dragged, p_drop.clone(), slot, cx);
            }))
            .child(toggle)
            .child(key_group)
            .child(value_cell)
            .child(actions)
            .into_any_element()
    }

    /// Tracks where a drag over a row would drop.
    fn hover_drop(
        &mut self,
        path: &[usize],
        container: bool,
        dragged: &DragNodes,
        event: &DragMoveEvent<DragNodes>,
        cx: &mut Context<Self>,
    ) {
        let over = event.bounds.contains(&event.event.position);
        if !over {
            if self.drop_target.as_ref().is_some_and(|t| t.path == path) {
                self.drop_target = None;
                cx.notify();
            }
            return;
        }
        let height = f32::from(event.bounds.size.height).max(1.0);
        let fraction = f32::from(event.event.position.y - event.bounds.top()) / height;
        let mut slot = drop_slot(fraction, container);
        if path.is_empty() {
            slot = DropSlot::Into;
        }
        // Not onto a dragged row or inside one of them.
        let blocked = dragged.paths.iter().any(|p| path.starts_with(p));
        let next = (!blocked).then(|| DropTarget {
            path: path.to_vec(),
            slot,
        });
        if self.drop_target != next {
            self.drop_target = next;
            cx.notify();
        }
    }

    fn table_row_element(
        &self,
        ix: usize,
        item: usize,
        theme: &Theme,
        dragging: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_value = self.doc.as_ref().and_then(|d| d.get(&[item]));
        let path = vec![item];
        let selected = self.is_selected(&path);
        let drop = self
            .drop_target
            .as_ref()
            .filter(|t| dragging && t.path == path)
            .map(|t| t.slot);
        let p_click = path.clone();
        let p_menu = path.clone();
        let p_move = path.clone();
        let p_drop = path.clone();
        let p_row_menu = path.clone();
        let drag = self.drag_payload(&path, Some(&format!("row {item}")));
        let ghost_theme = *theme;
        let mut row = div()
            .id(("table-row", ix))
            .h(px(ROW_H))
            .flex()
            .flex_row()
            .items_center()
            .font_family(mono_font())
            .text_size(px(12.0))
            .border_b_1()
            .border_color(theme.border)
            .when(self.search_hits > 0 && !self.query.is_empty(), |el| {
                el.bg(theme.accent_soft)
            })
            .when(selected, |el| el.bg(theme.selection))
            .hover(|s| s.bg(theme.hover))
            .when(drop == Some(DropSlot::Before), |el| {
                el.border_t_2().border_color(theme.accent)
            })
            .when(drop == Some(DropSlot::After), |el| {
                el.border_b_2().border_color(theme.accent)
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.open_menu(p_row_menu.clone(), ev.position, window, cx);
                }),
            )
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<DragNodes>, _window, cx| {
                    let dragged = event.drag(cx).clone();
                    this.hover_drop(&p_move, false, &dragged, event, cx);
                },
            ))
            .on_drop(cx.listener(move |this, dragged: &DragNodes, _, cx| {
                let slot = this
                    .drop_target
                    .as_ref()
                    .filter(|t| t.path == p_drop)
                    .map(|t| t.slot)
                    .unwrap_or(DropSlot::After);
                // A row only moves between rows, never into one.
                let slot = if slot == DropSlot::Into {
                    DropSlot::After
                } else {
                    slot
                };
                this.drop_nodes(dragged, p_drop.clone(), slot, cx);
            }))
            .child(
                div()
                    .id(("table-index", ix))
                    .w(px(INDEX_W))
                    .flex_shrink_0()
                    .px_2()
                    .text_color(theme.muted)
                    .cursor(CursorStyle::PointingHand)
                    .child(item.to_string())
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        this.click_node(p_click.clone(), &ev.modifiers(), window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_menu(p_menu.clone(), ev.position, window, cx);
                        }),
                    )
                    .on_drag(drag, move |drag: &DragNodes, _offset, _window, cx| {
                        let label = SharedString::from(drag.label.clone());
                        let theme = ghost_theme;
                        cx.new(|_| DragGhost { label, theme })
                    }),
            );

        for (ci, column) in self.table_cols.iter().enumerate() {
            let width = self.table_widths.get(ci).copied().unwrap_or(MIN_COL_W);
            let editing = self
                .edit
                .as_ref()
                .map(|e| matches!(&e.target, EditTarget::Cell { row, column: c } if *row == item && c == column))
                .unwrap_or(false);
            let cell: AnyElement = if editing {
                let input = self.edit.as_ref().map(|e| e.input.clone());
                div()
                    .w(px(width))
                    .flex_shrink_0()
                    .h(px(22.0))
                    .px_1()
                    .child(
                        div()
                            .size_full()
                            .overflow_hidden()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(theme.accent)
                            .bg(theme.bg)
                            .children(input),
                    )
                    .into_any_element()
            } else {
                let cell_value = row_value.and_then(|r| column.cell(r));
                let (text, colour) = match cell_value {
                    Some(v) => (preview_of(v), value_colour(v.kind(), theme)),
                    None => (String::new(), theme.muted),
                };
                let column = column.clone();
                div()
                    .id(("table-cell", ix * 100_000 + ci))
                    .w(px(width))
                    .flex_shrink_0()
                    .px_2()
                    .truncate()
                    .cursor(CursorStyle::IBeam)
                    .text_color(colour)
                    .child(text)
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if ev.click_count() >= 2 {
                            cx.stop_propagation();
                            this.begin_cell_edit(item, column.clone(), window, cx);
                        }
                    }))
                    .into_any_element()
            };
            row = row.child(cell);
        }

        let p_dup = item;
        let p_del = item;
        let p_more = path.clone();
        row.child(
            div()
                .w(px(ACTIONS_W))
                .flex_shrink_0()
                .flex()
                .flex_row()
                .gap_1()
                .items_center()
                .child(
                    icon_button(theme, ("table-dup", ix), "copy01").on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.duplicate_node(vec![p_dup], cx)
                        },
                    )),
                )
                .child(
                    icon_button(theme, ("table-del", ix), "trash").on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.delete_node(vec![p_del], cx)
                        },
                    )),
                )
                .child(
                    icon_button(theme, ("table-more", ix), "more-horizontal").on_click(
                        cx.listener(move |this, ev: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_menu(p_more.clone(), ev.position(), window, cx)
                        }),
                    ),
                ),
        )
        .into_any_element()
    }

    fn render_toolbar(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let mode = self.mode;
        let (can_undo, can_redo) = {
            let editor = self.text_editor.read(cx);
            (editor.can_undo(), editor.can_redo())
        };
        let mut bar =
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .when(theme.glass, |el| {
                    el.rounded_tl(px(crate::window_chrome::PANEL_RADIUS))
                        .rounded_tr(px(crate::window_chrome::PANEL_RADIUS))
                })
                .child(
                    tool_button(theme, "json-undo", "undo", "Undo", false)
                        .when(!can_undo, |b| b.opacity(0.45))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.undo(cx))),
                )
                .child(
                    tool_button(theme, "json-redo", "redo", "Redo", false)
                        .when(!can_redo, |b| b.opacity(0.45))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.redo(cx))),
                )
                .child(
                    tool_button(theme, "json-format", "text-format", "Format", false)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.format_doc(cx))),
                )
                .child(
                    tool_button(theme, "json-compact", "compact", "Compact", false)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.compact_doc(cx))),
                )
                .child(
                    tool_button(theme, "json-sort", "sort", "Sort…", false).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| this.open_sort_dialog(Vec::new(), cx),
                    )),
                )
                .child(
                    tool_button(theme, "json-transform", "transform", "Transform…", false)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_transform_dialog(Vec::new(), window, cx)
                        })),
                );

        if mode == Mode::Tree {
            bar = bar
                .child(
                    tool_button(theme, "json-expand", "expand-all", "Expand all", false)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.expand_all(cx))),
                )
                .child(
                    tool_button(
                        theme,
                        "json-collapse",
                        "collapse-all",
                        "Collapse all",
                        false,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.collapse_all(cx))),
                );
        }
        if mode == Mode::Table {
            bar = bar.child(
                tool_button(theme, "json-add-row", "row-insert", "Add row", false).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        let index = this.doc.as_ref().map(|d| d.child_count()).unwrap_or(0);
                        this.insert_row(index, window, cx);
                    }),
                ),
            );
        }

        let count = if self.query.is_empty() {
            String::new()
        } else if self.search_hits == 0 {
            "No matches".to_string()
        } else {
            format!("{} of {}", self.search_active + 1, self.search_hits)
        };
        let mut bar = bar
            .child(div().flex_1())
            .child(
                div()
                    .w(px(180.0))
                    .h(px(24.0))
                    .min_w(px(96.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.bg)
                    .overflow_hidden()
                    .child(self.search_editor.clone()),
            )
            .child(
                div()
                    .min_w(px(56.0))
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .child(count),
            )
            .child(
                icon_button(theme, "json-hit-prev", "arrow-up01")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.step_hit(false, cx))),
            )
            .child(
                icon_button(theme, "json-hit-next", "arrow-down01")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.step_hit(true, cx))),
            )
            .child(
                tool_button(
                    theme,
                    "json-replace-toggle",
                    "replace",
                    "Find and replace",
                    self.show_replace,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.show_replace = !this.show_replace;
                    cx.notify();
                })),
            );
        if self.show_replace {
            bar = bar
                .child(
                    div()
                        .w(px(160.0))
                        .h(px(24.0))
                        .min_w(px(96.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.bg)
                        .overflow_hidden()
                        .child(self.replace_editor.clone()),
                )
                .child(
                    tool_button(theme, "json-replace-one", "tick02", "Replace", false).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.replace_current(cx)),
                    ),
                )
                .child(
                    tool_button(
                        theme,
                        "json-replace-all",
                        "check-list",
                        "Replace all",
                        false,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.replace_all(cx))),
                );
        }
        bar
    }

    fn render_banner(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.error.is_none() && self.notice.is_none() {
            return None;
        }
        let mut col = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_shrink_0()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.surface);
        if let Some(err) = self.error.as_ref() {
            let (line, column) = (err.line, err.column);
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(12.0))
                            .text_color(theme.danger)
                            .child(format!("Not valid JSON: {err}")),
                    )
                    .when(self.mode == Mode::Text, |el| {
                        el.child(
                            tool_button(
                                theme,
                                "json-goto-error",
                                "center-focus",
                                "Show the error",
                                false,
                            )
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| {
                                    this.goto_error(line, column, window, cx)
                                },
                            )),
                        )
                    })
                    .child(
                        tool_button(theme, "json-repair", "repair", "Repair", false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.repair(cx))),
                    ),
            );
        }
        if let Some((message, is_error)) = self.notice.as_ref() {
            let colour = if *is_error { theme.danger } else { theme.muted };
            col = col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(colour)
                    .child(message.clone()),
            );
        }
        Some(col)
    }

    /// Puts the Text caret on the position a parse error names.
    fn goto_error(
        &mut self,
        line: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = offset_of(&self.text, line, column);
        let handle = self.text_editor.read(cx).focus_handle(cx);
        self.text_editor
            .update(cx, |editor, cx| editor.select(offset..offset, cx));
        window.focus(&handle, cx);
        cx.notify();
    }

    fn render_text(&self) -> Div {
        div()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(self.text_editor.clone())
    }

    fn render_tree(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        if self.doc.is_none() {
            return message_box(
                theme,
                "This is not valid JSON. Fix the syntax, or use Repair above.",
            );
        }
        if self.tree_rows.is_empty() {
            return message_box(theme, "Nothing matches the search.");
        }
        let view = cx.entity();
        let list = uniform_list(
            "json-tree-rows",
            self.tree_rows.len(),
            move |range: Range<usize>, window: &mut Window, app: &mut App| {
                view.update(app, |this, cx| this.tree_rows_for(range, window, cx))
            },
        )
        .track_scroll(&self.tree_scroll)
        .size_full();
        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .child(list)
    }

    fn render_table(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if self.doc.is_none() {
            return message_box(
                theme,
                "This is not valid JSON. Fix the syntax, or use Repair above.",
            )
            .into_any_element();
        }
        if let Some(message) = self.table_error() {
            return message_box(theme, &message).into_any_element();
        }
        if self.table_cols.is_empty() && self.table_rows.is_empty() {
            return message_box(theme, "The list is empty. Use + Row to add an object.")
                .into_any_element();
        }
        if self.table_rows.is_empty() {
            return message_box(theme, "Nothing matches the search.").into_any_element();
        }

        let total = INDEX_W + self.table_widths.iter().sum::<f32>() + ACTIONS_W;
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(ROW_H))
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(11.0))
            .text_color(theme.muted)
            .child(div().w(px(INDEX_W)).flex_shrink_0().px_2().child("#"));
        for (ci, column) in self.table_cols.iter().enumerate() {
            let width = self.table_widths.get(ci).copied().unwrap_or(MIN_COL_W);
            let sorted = self
                .table_sort
                .as_ref()
                .filter(|(path, _)| *path == column.path)
                .map(|(_, descending)| *descending);
            header = header.child(
                div()
                    .id(("table-head", ci))
                    .w(px(width))
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.text_color(theme.fg))
                    .child(div().truncate().child(column.label()))
                    .children(sorted.map(|descending| {
                        app_icon::icon(
                            if descending {
                                "arrow-down01"
                            } else {
                                "arrow-up01"
                            },
                            11.0,
                        )
                        .text_color(theme.accent)
                    }))
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.sort_by_column(ci, cx)),
                    ),
            );
        }
        header = header.child(div().w(px(ACTIONS_W)).flex_shrink_0());

        let view = cx.entity();
        let list = uniform_list(
            "json-table-rows",
            self.table_rows.len(),
            move |range: Range<usize>, window: &mut Window, app: &mut App| {
                view.update(app, |this, cx| this.table_rows_for(range, window, cx))
            },
        )
        .track_scroll(&self.table_scroll)
        .size_full();

        let inner = div()
            .w(px(total))
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_1().min_h(px(0.0)).w_full().child(list));

        div()
            .id("json-table-scroll")
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_x_scroll()
            .child(inner)
            .into_any_element()
    }

    /// Pushes search highlights into the Text editor. Only the Text view shows
    /// them, so this runs once per query or edit and only in that view.
    fn sync_text_search(&mut self, cx: &mut Context<Self>) {
        if !self.search_dirty || self.mode != Mode::Text {
            return;
        }
        self.search_dirty = false;
        let ranges = if self.query.is_empty() {
            Vec::new()
        } else {
            self.text_editor.read(cx).find_ranges(&self.query)
        };
        self.search_hits = ranges.len();
        if ranges.is_empty() {
            self.search_active = 0;
        } else {
            self.search_active = self.search_active.min(ranges.len() - 1);
        }
        self.text_editor
            .update(cx, |editor, cx| editor.set_search(ranges, None, cx));
    }

    fn render_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let rows = menu.entries.iter().enumerate().map(|(i, entry)| {
            let Some(cmd) = entry.cmd else {
                return div()
                    .h(px(1.0))
                    .mx_2()
                    .my_1()
                    .bg(theme.border)
                    .into_any_element();
            };
            let colour = if entry.danger { theme.danger } else { theme.fg };
            div()
                .id(("json-menu", i))
                .h(px(MENU_ROW_H))
                .px_3()
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(colour)
                .cursor(CursorStyle::PointingHand)
                .hover(|s| s.bg(theme.hover))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.run_menu(cmd, window, cx);
                }))
                .child(entry.label)
                .into_any_element()
        });
        let panel = div()
            .w(px(MENU_W))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            // The panel hides what is under it, so a press on a row is not
            // also a press on the tree or table beneath.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.menu = None;
                cx.notify();
            }))
            .children(rows);
        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.0))
                    .child(panel),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// A centred card over a dimmed backdrop, for the Sort and Transform dialogs.
    fn dialog_frame(
        &self,
        theme: &Theme,
        title: &str,
        width: f32,
        body: impl IntoElement,
        footer: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("json-dialog-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000066))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_dialog(window, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(width))
                    .max_h(px(640.0))
                    .p_4()
                    .gap_3()
                    .rounded(px(12.0))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child(title.to_string()),
                    )
                    .child(body)
                    .child(footer),
            )
            .into_any_element()
    }

    fn render_dialog(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.dialog.as_ref()? {
            Dialog::Sort(dialog) => Some(self.render_sort_dialog(dialog, theme, cx)),
            Dialog::Transform(dialog) => Some(self.render_transform_dialog(dialog, theme, cx)),
        }
    }

    fn render_sort_dialog(
        &self,
        dialog: &SortDialog,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = |text: &str| {
            div()
                .text_size(px(11.0))
                .text_color(theme.muted)
                .child(text.to_string())
        };
        let mut body = div().flex().flex_col().gap_2();
        if dialog.is_list {
            let mut chips = div().flex().flex_row().flex_wrap().gap_1();
            let mut options: Vec<(String, String)> =
                vec![(String::new(), "(the items)".to_string())];
            options.extend(dialog.fields.iter().map(|f| (f.clone(), f.clone())));
            for (i, (property, shown)) in options.into_iter().enumerate() {
                let active = dialog.property == property;
                chips = chips.child(button(theme, ("sort-field", i), shown, active).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(Dialog::Sort(d)) = this.dialog.as_mut() {
                            d.property = property.clone();
                        }
                        cx.notify();
                    }),
                ));
            }
            body = body.child(label("Sort the list by")).child(chips);
        } else {
            body = body.child(label("Sort the keys of this object"));
        }
        let mut direction = div().flex().flex_row().gap_1();
        for (i, (descending, text)) in [(false, "Ascending"), (true, "Descending")]
            .into_iter()
            .enumerate()
        {
            direction = direction.child(
                button(
                    theme,
                    ("sort-direction", i),
                    text,
                    dialog.descending == descending,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(Dialog::Sort(d)) = this.dialog.as_mut() {
                        d.descending = descending;
                    }
                    cx.notify();
                })),
            );
        }
        body = body.child(direction);
        if dialog.path.is_empty() {
            body = body.child(label("Or sort the whole file at once")).child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        button(theme, "sort-all-keys", "All keys A to Z", false).on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.dialog = None;
                                this.sort_all_keys(cx);
                                window.focus(&this.focus, cx);
                            }),
                        ),
                    )
                    .child(
                        button(theme, "sort-all-lists", "All lists", false).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| {
                                this.dialog = None;
                                this.sort_all_lists(cx);
                                window.focus(&this.focus, cx);
                            },
                        )),
                    ),
            );
        }
        let footer = div()
            .flex()
            .flex_row()
            .justify_end()
            .gap_2()
            .child(button(theme, "sort-cancel", "Cancel", false).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.close_dialog(window, cx)),
            ))
            .child(button(theme, "sort-apply", "Sort", true).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.apply_sort(window, cx)),
            ));
        self.dialog_frame(theme, "Sort", 460.0, body, footer, cx)
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_rows(
    value: &Value,
    expanded: &HashSet<JsonPath>,
    path: &mut JsonPath,
    depth: usize,
    key: Option<&str>,
    index: Option<usize>,
    filter: Option<&str>,
    out: &mut Vec<TreeRow>,
    hits: &mut usize,
) {
    let self_hit = filter.is_some_and(|q| node_matches(value, key, q));
    let below = filter.is_some_and(|q| has_match_below(value, q));
    if filter.is_some() && !self_hit && !below {
        return;
    }
    if self_hit {
        *hits += 1;
    }
    let container = value.is_container();
    let open = container && (expanded.contains(path) || (filter.is_some() && below));
    let label = match (key, index) {
        (Some(k), _) => Some(k.to_string()),
        (None, Some(i)) => Some(i.to_string()),
        _ => None,
    };
    let (colour, url, stamp, flag) = match value {
        Value::String(s) if s.len() <= 2048 => (
            colour_of(s),
            is_url(s).then(|| s.trim().to_string()),
            None,
            false,
        ),
        Value::Number(n) => (None, None, timestamp_label(n), false),
        Value::Bool(b) => (None, None, None, *b),
        _ => (None, None, None, false),
    };
    out.push(TreeRow {
        path: path.clone(),
        depth,
        label,
        is_index: index.is_some(),
        kind: value.kind(),
        preview: preview_of(value),
        open,
        matched: self_hit,
        flag,
        colour,
        stamp,
        url,
    });
    if !open {
        return;
    }
    match value {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                path.push(i);
                walk_rows(
                    item,
                    expanded,
                    path,
                    depth + 1,
                    None,
                    Some(i),
                    filter,
                    out,
                    hits,
                );
                path.pop();
            }
        }
        Value::Object(entries) => {
            for (i, (k, item)) in entries.iter().enumerate() {
                path.push(i);
                walk_rows(
                    item,
                    expanded,
                    path,
                    depth + 1,
                    Some(k),
                    None,
                    filter,
                    out,
                    hits,
                );
                path.pop();
            }
        }
        _ => {}
    }
}

fn node_matches(value: &Value, key: Option<&str>, query: &str) -> bool {
    if key.is_some_and(|k| k.to_lowercase().contains(query)) {
        return true;
    }
    !value.is_container() && value.to_compact().to_lowercase().contains(query)
}

fn has_match_below(value: &Value, query: &str) -> bool {
    match value {
        Value::Array(items) => items
            .iter()
            .any(|item| node_matches(item, None, query) || has_match_below(item, query)),
        Value::Object(entries) => entries
            .iter()
            .any(|(k, item)| node_matches(item, Some(k), query) || has_match_below(item, query)),
        _ => false,
    }
}

fn clip(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        text
    } else {
        let mut clipped: String = text.chars().take(max).collect();
        clipped.push('…');
        clipped
    }
}

/// One-line summary of a value: scalars as JSON text, containers by size.
fn preview_of(value: &Value) -> String {
    match value {
        Value::Object(entries) if entries.is_empty() => "{}".to_string(),
        Value::Object(entries) => format!(
            "{{ {} {} }}",
            entries.len(),
            if entries.len() == 1 { "key" } else { "keys" }
        ),
        Value::Array(items) if items.is_empty() => "[]".to_string(),
        Value::Array(items) => format!(
            "[ {} {} ]",
            items.len(),
            if items.len() == 1 { "item" } else { "items" }
        ),
        _ => clip(value.to_compact(), MAX_PREVIEW),
    }
}

fn value_colour(kind: Kind, theme: &Theme) -> Rgba {
    match kind {
        Kind::String => theme.code,
        Kind::Number => theme.accent,
        Kind::Bool => theme.heading,
        Kind::Null => theme.muted,
        Kind::Array | Kind::Object => theme.muted,
    }
}

fn button(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(24.0))
        .px_2()
        .rounded(px(5.0))
        .border_1()
        .border_color(if active { theme.accent } else { theme.border })
        .bg(if active {
            theme.accent_soft
        } else {
            theme.surface
        })
        .text_size(px(12.0))
        .text_color(if active { theme.accent } else { theme.fg })
        .cursor(CursorStyle::PointingHand)
        .hover(|s| s.bg(theme.hover))
        .child(label.into())
}

/// A small label that appears under the pointer, for the icon-only buttons.
struct Tip(SharedString, Theme);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.1;
        div()
            .px_2()
            .py_1()
            .rounded(px(5.0))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .text_size(px(11.0))
            .text_color(theme.fg)
            .child(self.0.clone())
    }
}

fn tip_view(text: &'static str, theme: Theme, cx: &mut App) -> gpui::AnyView {
    cx.new(|_| Tip(text.into(), theme)).into()
}

/// A toolbar button that shows only an icon; `tip` names it on hover.
fn tool_button(
    theme: &Theme,
    id: impl Into<ElementId>,
    icon: &'static str,
    tip: &'static str,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(28.0))
        .h(px(24.0))
        .flex_shrink_0()
        .rounded(px(5.0))
        .border_1()
        .border_color(if active { theme.accent } else { theme.border })
        .bg(if active {
            theme.accent_soft
        } else {
            theme.surface
        })
        .cursor(CursorStyle::PointingHand)
        .hover(|s| s.bg(theme.hover))
        .tooltip({
            let theme = *theme;
            move |_, cx| tip_view(tip, theme, cx)
        })
        .child(app_icon::icon(icon, 15.0).text_color(if active { theme.accent } else { theme.fg }))
}

/// The hover text for a row-level icon.
fn icon_tip(icon: &str) -> &'static str {
    match icon {
        "plus-sign" => "Add",
        "copy01" => "Duplicate",
        "trash" => "Remove",
        "pencil-edit01" => "Edit value",
        "more-horizontal" => "More actions",
        "external-link" => "Open link",
        "arrow-up01" => "Previous match",
        "arrow-down01" => "Next match",
        _ => "",
    }
}

fn icon_button(theme: &Theme, id: impl Into<ElementId>, icon: &'static str) -> Stateful<Div> {
    let tip = icon_tip(icon);
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(20.0))
        .h(px(20.0))
        .rounded(px(4.0))
        .cursor(CursorStyle::PointingHand)
        .hover(|s| s.bg(theme.hover))
        .when(!tip.is_empty(), |el| {
            let theme = *theme;
            el.tooltip(move |_, cx| tip_view(tip, theme, cx))
        })
        .child(app_icon::icon(icon, 13.0).text_color(theme.muted))
}

fn message_box(theme: &Theme, message: &str) -> Div {
    div()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .text_size(px(13.0))
        .text_color(theme.muted)
        .child(message.to_string())
}

impl Render for JsonView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_name(&self.theme_name, window.appearance()).with_glass(self.glass);
        match self.mode {
            Mode::Tree => self.refresh_tree(),
            Mode::Table => self.refresh_table(),
            Mode::Text => self.sync_text_search(cx),
        }
        let body: AnyElement = match self.mode {
            Mode::Text => self.render_text().into_any_element(),
            Mode::Tree => self.render_tree(&theme, cx).into_any_element(),
            Mode::Table => self.render_table(&theme, cx),
        };
        let banner = self.render_banner(&theme, cx);
        let toolbar = self.render_toolbar(&theme, cx);
        let menu = self.render_menu(&theme, cx);
        let dialog = self.render_dialog(&theme, cx);
        div()
            .id("json-view")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, _: &editor::Cancel, window, cx| {
                if this.menu.is_some() {
                    this.menu = None;
                    cx.notify();
                } else if this.dialog.is_some() {
                    this.close_dialog(window, cx);
                } else if !this.selection.is_empty() {
                    this.selection.clear();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &editor::Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &editor::Redo, _, cx| this.redo(cx)))
            .on_action(cx.listener(|this, _: &editor::Copy, _, cx| this.copy_selection(false, cx)))
            .on_action(cx.listener(|this, _: &editor::Cut, _, cx| this.copy_selection(true, cx)))
            .on_action(
                cx.listener(|this, _: &editor::Paste, window, cx| this.paste_clipboard(window, cx)),
            )
            .on_action(cx.listener(|this, _: &editor::SelectAll, _, cx| this.select_all(cx)))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .when(!theme.glass, |el| el.bg(theme.bg))
            .text_color(theme.fg)
            .child(toolbar)
            .when_some(banner, |el, banner| el.child(banner))
            .child(body)
            .children(menu)
            .children(dialog)
    }
}

impl Focusable for JsonView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            Mode::Text => self.text_editor.read(cx).focus_handle(cx),
            Mode::Tree | Mode::Table => self.focus.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Transform dialog
// ---------------------------------------------------------------------------

/// Longest preview shown in the Transform dialog, in lines.
const PREVIEW_LINES: usize = 300;

/// The "Transform" dialog: a query in one of three languages (or the
/// Filter / Sort / Pick form that writes one), with a live preview.
struct TransformDialog {
    path: JsonPath,
    language: Language,
    query: Entity<Editor>,
    filter_value: Entity<Editor>,
    wizard: Wizard,
    fields: Vec<String>,
    /// The node being transformed, as it was when the dialog opened.
    input: Value,
    preview: String,
    preview_error: bool,
}

impl JsonView {
    fn open_transform_dialog(
        &mut self,
        path: JsonPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.doc.as_ref().and_then(|d| d.get(&path)).cloned() else {
            self.notify_user("Fix the JSON syntax first, or use Repair", true);
            cx.notify();
            return;
        };
        self.menu = None;
        self.edit = None;
        let language = Language::JsonQuery;
        let weak = cx.weak_entity();
        let theme_name = self.theme_name.clone();

        let query = cx.new(|cx| {
            let mut editor = Editor::new(false, cx);
            editor.theme_name = theme_name.clone();
            editor
        });
        let w_change = weak.clone();
        let w_cancel = weak.clone();
        query.update(cx, |editor, cx| {
            editor.set_text(language.default_query(), cx);
            editor.on_change = Some(Box::new(move |_, cx| {
                let _ = w_change.update(cx, |this, cx| this.run_transform(cx));
            }));
            editor.on_cancel = Some(Box::new(move |cx: &mut App| {
                let w = w_cancel.clone();
                cx.defer(move |cx| {
                    let _ = w.update(cx, |this, cx| this.dismiss_dialog(cx));
                });
            }));
        });

        let filter_value = cx.new(|cx| {
            Editor::new(true, cx)
                .with_placeholder("Value to compare with")
                .with_padding(6.0, 2.0)
        });
        let w_change = weak.clone();
        let w_cancel = weak.clone();
        filter_value.update(cx, |editor, _| {
            editor.theme_name = theme_name.clone();
            editor.on_change = Some(Box::new(move |_, cx| {
                let _ = w_change.update(cx, |this, cx| this.wizard_changed(cx));
            }));
            editor.on_cancel = Some(Box::new(move |cx: &mut App| {
                let w = w_cancel.clone();
                cx.defer(move |cx| {
                    let _ = w.update(cx, |this, cx| this.dismiss_dialog(cx));
                });
            }));
        });

        let fields = wizard_fields(&input);
        self.edit_window = Some(window.window_handle());
        self.dialog = Some(Dialog::Transform(Box::new(TransformDialog {
            path,
            language,
            query: query.clone(),
            filter_value,
            wizard: Wizard::default(),
            fields,
            input,
            preview: String::new(),
            preview_error: false,
        })));
        let handle = query.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.run_transform(cx);
        cx.notify();
    }

    /// Closes the open dialog from a deferred Escape and gives focus back.
    fn dismiss_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        if let Some(handle) = self.edit_window {
            let focus = self.focus.clone();
            let _ = handle.update(cx, |_, window, cx| window.focus(&focus, cx));
        }
        cx.notify();
    }

    /// Runs the dialog's query on its input and stores the preview.
    fn run_transform(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Transform(dialog)) = self.dialog.as_ref() else {
            return;
        };
        let text = dialog.query.read(cx).text().to_string();
        let result = json_query::run(dialog.language, &text, &dialog.input);
        let (preview, error) = match result {
            Ok(value) => {
                let pretty = value.to_pretty(&self.style.indent);
                let mut lines: Vec<&str> = pretty.lines().take(PREVIEW_LINES + 1).collect();
                if lines.len() > PREVIEW_LINES {
                    lines.truncate(PREVIEW_LINES);
                    lines.push("…");
                }
                (lines.join("\n"), false)
            }
            Err(message) => (message, true),
        };
        if let Some(Dialog::Transform(dialog)) = self.dialog.as_mut() {
            dialog.preview = preview;
            dialog.preview_error = error;
        }
        cx.notify();
    }

    /// The Filter / Sort / Pick form changed: rewrite the query from it.
    fn wizard_changed(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Transform(dialog)) = self.dialog.as_mut() else {
            return;
        };
        let typed = dialog.filter_value.read(cx).text().to_string();
        if let Some(filter) = dialog.wizard.filter.as_mut() {
            filter.2 = typed;
        }
        let wizard = &dialog.wizard;
        let empty = wizard.filter.is_none() && wizard.sort.is_none() && wizard.pick.is_empty();
        let text = if empty {
            dialog.language.default_query().to_string()
        } else {
            wizard_query(dialog.language, wizard)
        };
        let query = dialog.query.clone();
        query.update(cx, |editor, cx| editor.set_text(&text, cx));
        self.run_transform(cx);
    }

    fn set_transform_language(&mut self, language: Language, cx: &mut Context<Self>) {
        if let Some(Dialog::Transform(dialog)) = self.dialog.as_mut() {
            dialog.language = language;
        }
        self.wizard_changed(cx);
    }

    fn apply_transform(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Transform(dialog)) = self.dialog.as_ref() else {
            return;
        };
        let text = dialog.query.read(cx).text().to_string();
        let result = json_query::run(dialog.language, &text, &dialog.input);
        let path = dialog.path.clone();
        match result {
            Ok(value) => {
                self.dialog = None;
                if self.mutate(cx, |doc| doc.set(&path, value)).is_some() {
                    self.notify_user("Transformed", false);
                }
                window.focus(&self.focus, cx);
            }
            Err(message) => {
                self.notify_user(message, true);
            }
        }
        cx.notify();
    }

    fn render_transform_dialog(
        &self,
        dialog: &TransformDialog,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = |text: &str| {
            div()
                .text_size(px(11.0))
                .text_color(theme.muted)
                .child(text.to_string())
        };
        let input_box = |child: AnyElement, height: f32| {
            div()
                .h(px(height))
                .w_full()
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg)
                .overflow_hidden()
                .child(child)
        };

        let mut languages = div().flex().flex_row().gap_1();
        for (i, language) in Language::ALL.into_iter().enumerate() {
            languages = languages.child(
                button(
                    theme,
                    ("transform-language", i),
                    language.label(),
                    dialog.language == language,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_transform_language(language, cx)
                })),
            );
        }

        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(label("Language"))
            .child(languages);

        if !dialog.fields.is_empty() {
            // Filter
            let mut filter_fields = div().flex().flex_row().flex_wrap().gap_1();
            let filter_now = dialog.wizard.filter.as_ref().map(|f| f.0.clone());
            filter_fields = filter_fields.child(
                button(theme, "wizard-filter-none", "(none)", filter_now.is_none()).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(Dialog::Transform(d)) = this.dialog.as_mut() {
                            d.wizard.filter = None;
                        }
                        this.wizard_changed(cx);
                    }),
                ),
            );
            for (i, field) in dialog.fields.iter().enumerate() {
                let active = filter_now.as_deref() == Some(field.as_str());
                let field = field.clone();
                filter_fields = filter_fields.child(
                    button(theme, ("wizard-filter-field", i), field.clone(), active).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(Dialog::Transform(d)) = this.dialog.as_mut() {
                                let (op, value) = match d.wizard.filter.as_ref() {
                                    Some((_, op, value)) => (*op, value.clone()),
                                    None => (FilterOp::Eq, String::new()),
                                };
                                d.wizard.filter = Some((field.clone(), op, value));
                            }
                            this.wizard_changed(cx);
                        }),
                    ),
                );
            }
            body = body.child(label("Filter")).child(filter_fields);
            if let Some((_, op_now, _)) = dialog.wizard.filter.as_ref() {
                let mut ops = div().flex().flex_row().gap_1();
                for (i, op) in FilterOp::ALL.into_iter().enumerate() {
                    ops = ops.child(
                        button(theme, ("wizard-filter-op", i), op.symbol(), *op_now == op)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(Dialog::Transform(d)) = this.dialog.as_mut() {
                                    if let Some(filter) = d.wizard.filter.as_mut() {
                                        filter.1 = op;
                                    }
                                }
                                this.wizard_changed(cx);
                            })),
                    );
                }
                body = body.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(ops)
                        .child(div().flex_1().child(input_box(
                            dialog.filter_value.clone().into_any_element(),
                            24.0,
                        ))),
                );
            }

            // Sort
            let mut sort_fields = div().flex().flex_row().flex_wrap().gap_1();
            let sort_now = dialog.wizard.sort.clone();
            sort_fields = sort_fields.child(
                button(theme, "wizard-sort-none", "(none)", sort_now.is_none()).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(Dialog::Transform(d)) = this.dialog.as_mut() {
                            d.wizard.sort = None;
                        }
                        this.wizard_changed(cx);
                    }),
                ),
            );
            for (i, field) in dialog.fields.iter().enumerate() {
                let active = sort_now.as_ref().is_some_and(|(f, _)| f == field);
                let field = field.clone();
                sort_fields = sort_fields.child(
                    button(theme, ("wizard-sort-field", i), field.clone(), active).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(Dialog::Transform(d)) = this.dialog.as_mut() {
                                let descending = d.wizard.sort.as_ref().is_some_and(|(_, d)| *d);
                                d.wizard.sort = Some((field.clone(), descending));
                            }
                            this.wizard_changed(cx);
                        }),
                    ),
                );
            }
            body = body.child(label("Sort")).child(sort_fields);
            if let Some((_, descending)) = sort_now {
                let mut direction = div().flex().flex_row().gap_1();
                for (i, (desc, text)) in [(false, "Ascending"), (true, "Descending")]
                    .into_iter()
                    .enumerate()
                {
                    direction = direction.child(
                        button(theme, ("wizard-sort-dir", i), text, descending == desc).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(Dialog::Transform(d)) = this.dialog.as_mut() {
                                    if let Some(sort) = d.wizard.sort.as_mut() {
                                        sort.1 = desc;
                                    }
                                }
                                this.wizard_changed(cx);
                            }),
                        ),
                    );
                }
                body = body.child(direction);
            }

            // Pick
            let mut pick_fields = div().flex().flex_row().flex_wrap().gap_1();
            for (i, field) in dialog.fields.iter().enumerate() {
                let active = dialog.wizard.pick.contains(field);
                let field = field.clone();
                pick_fields = pick_fields.child(
                    button(theme, ("wizard-pick-field", i), field.clone(), active).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(Dialog::Transform(d)) = this.dialog.as_mut() {
                                if let Some(at) = d.wizard.pick.iter().position(|f| *f == field) {
                                    d.wizard.pick.remove(at);
                                } else {
                                    d.wizard.pick.push(field.clone());
                                }
                            }
                            this.wizard_changed(cx);
                        }),
                    ),
                );
            }
            body = body.child(label("Pick")).child(pick_fields);
        }

        body = body
            .child(label("Query"))
            .child(input_box(dialog.query.clone().into_any_element(), 84.0))
            .child(label("Preview"));
        let preview_colour = if dialog.preview_error {
            theme.danger
        } else {
            theme.fg
        };
        let lines = dialog.preview.lines().map(|line| {
            div().whitespace_nowrap().child(if line.is_empty() {
                " ".to_string()
            } else {
                line.to_string()
            })
        });
        body = body.child(
            div()
                .id("json-transform-preview")
                .h(px(170.0))
                .w_full()
                .p_2()
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg)
                .overflow_y_scroll()
                .font_family(mono_font())
                .text_size(px(12.0))
                .text_color(preview_colour)
                .children(lines),
        );

        let footer = div()
            .flex()
            .flex_row()
            .justify_end()
            .gap_2()
            .child(button(theme, "transform-cancel", "Cancel", false).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.close_dialog(window, cx)),
            ))
            .child(
                button(theme, "transform-apply", "Transform", true)
                    .when(dialog.preview_error, |b| b.opacity(0.5))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.apply_transform(window, cx)
                    })),
            );
        let body = div()
            .id("json-transform-body")
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .child(body);
        self.dialog_frame(theme, "Transform", 680.0, body, footer, cx)
    }
}

// ---------------------------------------------------------------------------
// Scripted input (debug builds)
// ---------------------------------------------------------------------------

/// `0/2/1` as a path, `root` (or an empty text) as the top level.
#[cfg(debug_assertions)]
fn script_path(text: &str) -> Option<JsonPath> {
    let text = text.trim();
    if text.is_empty() || text == "root" {
        return Some(Vec::new());
    }
    text.split('/').map(|p| p.parse::<usize>().ok()).collect()
}

#[cfg(debug_assertions)]
impl JsonView {
    /// Key=value lines describing the view, for `state` in scripted runs.
    pub fn state_summary(&self, cx: &App) -> String {
        let join = |paths: &[JsonPath]| {
            paths
                .iter()
                .map(|p| {
                    if p.is_empty() {
                        "root".to_string()
                    } else {
                        p.iter().map(usize::to_string).collect::<Vec<_>>().join("/")
                    }
                })
                .collect::<Vec<_>>()
                .join("|")
        };
        let editor = self.text_editor.read(cx);
        let mut out = String::new();
        out.push_str(&format!("json_mode={}\n", self.mode.id()));
        out.push_str(&format!("json_valid={}\n", self.doc.is_some()));
        out.push_str(&format!("json_selection={}\n", join(&self.selection)));
        out.push_str(&format!(
            "json_cursor={}\n",
            self.cursor
                .as_ref()
                .map_or(String::new(), |c| join(std::slice::from_ref(c)))
        ));
        out.push_str(&format!(
            "json_menu={}\n",
            self.menu
                .as_ref()
                .map(|m| {
                    m.entries
                        .iter()
                        .map(|e| if e.cmd.is_some() { e.label } else { "-" })
                        .collect::<Vec<_>>()
                        .join("|")
                })
                .unwrap_or_default()
        ));
        out.push_str(&format!(
            "json_dialog={}\n",
            match &self.dialog {
                None => "none",
                Some(Dialog::Sort(_)) => "sort",
                Some(Dialog::Transform(_)) => "transform",
            }
        ));
        if let Some(Dialog::Transform(d)) = &self.dialog {
            out.push_str(&format!(
                "json_preview={}\njson_preview_error={}\n",
                d.preview.replace('\n', " "),
                d.preview_error
            ));
        }
        out.push_str(&format!(
            "json_notice={}\n",
            self.notice
                .as_ref()
                .map_or(String::new(), |(m, _)| m.clone())
        ));
        out.push_str(&format!("json_hits={}\n", self.search_hits));
        out.push_str(&format!("json_active_hit={}\n", self.search_active));
        out.push_str(&format!("json_tree_rows={}\n", self.tree_rows.len()));
        out.push_str(&format!("json_table_rows={}\n", self.table_rows.len()));
        out.push_str(&format!(
            "json_table_cols={}\n",
            self.table_cols
                .iter()
                .map(Column::label)
                .collect::<Vec<_>>()
                .join("|")
        ));
        out.push_str(&format!(
            "json_table_sort={}\n",
            self.table_sort
                .as_ref()
                .map_or(String::new(), |(p, d)| format!(
                    "{}:{}",
                    p.join("."),
                    if *d { "desc" } else { "asc" }
                ))
        ));
        out.push_str(&format!("json_can_undo={}\n", editor.can_undo()));
        out.push_str(&format!("json_can_redo={}\n", editor.can_redo()));
        out.push_str(&format!("json_editing={}\n", self.edit.is_some()));
        out
    }

    /// One scripted command; see `src/test_script.rs` (`json <command>`).
    pub fn test_command(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (word, rest) = spec.split_once(' ').unwrap_or((spec, ""));
        let rest = rest.trim();
        let modifiers = |shift: bool, cmd: bool| Modifiers {
            shift,
            platform: cmd && Os::current() == Os::Mac,
            control: cmd && Os::current() != Os::Mac,
            ..Modifiers::default()
        };
        // Row paths are re-derived each frame; make sure they exist before acting.
        match self.mode {
            Mode::Tree => self.refresh_tree(),
            Mode::Table => self.refresh_table(),
            Mode::Text => {}
        }
        match word {
            "focus" => window.focus(&self.focus, cx),
            "select" | "select-add" | "select-range" => {
                let Some(path) = script_path(rest) else {
                    eprintln!("[script] json: bad path {rest:?}");
                    return;
                };
                let m = match word {
                    "select-add" => modifiers(false, true),
                    "select-range" => modifiers(true, false),
                    _ => modifiers(false, false),
                };
                self.click_node(path, &m, window, cx);
            }
            "expand-all" => self.expand_all(cx),
            "collapse-all" => self.collapse_all(cx),
            "undo" => self.undo(cx),
            "redo" => self.redo(cx),
            "copy" => self.copy_selection(false, cx),
            "cut" => self.copy_selection(true, cx),
            "paste" => self.paste_clipboard(window, cx),
            "delete" => self.delete_selection(cx),
            "duplicate" => self.duplicate_selection(cx),
            "select-all" => self.select_all(cx),
            "format" => self.format_doc(cx),
            "compact" => self.compact_doc(cx),
            "repair" => self.repair(cx),
            "insert" => {
                let kind = match rest {
                    "object" => Kind::Object,
                    "array" => Kind::Array,
                    _ => Kind::Null,
                };
                self.insert_new(kind, window, cx);
            }
            "convert" => {
                let to = match rest {
                    "object" => ConvertTo::Object,
                    "array" => ConvertTo::Array,
                    _ => ConvertTo::Value,
                };
                if let Some(path) = self.cursor.clone() {
                    self.convert_node(path, to, cx);
                }
            }
            "extract" => {
                if let Some(path) = self.cursor.clone() {
                    self.extract_node(path, cx);
                }
            }
            "toggle" => {
                if let Some(path) = script_path(rest) {
                    self.toggle_bool(path, cx);
                }
            }
            "edit-value" | "edit-key" | "edit-cell" => {
                let (target, text) = rest.split_once(' ').unwrap_or((rest, ""));
                let text = text.to_string();
                match word {
                    "edit-cell" => {
                        // edit-cell <row> <a.b> <text...>
                        let mut parts = rest.splitn(3, ' ');
                        let row = parts.next().and_then(|r| r.parse::<usize>().ok());
                        let column = parts.next().unwrap_or("");
                        let text = parts.next().unwrap_or("").to_string();
                        if let Some(row) = row {
                            let column = Column {
                                path: column.split('.').map(str::to_string).collect(),
                            };
                            self.begin_cell_edit(row, column, window, cx);
                            self.finish_scripted_edit(&text, cx);
                        }
                    }
                    _ => {
                        let Some(path) = script_path(target) else {
                            return;
                        };
                        if word == "edit-key" {
                            self.begin_key_edit(path, window, cx);
                        } else {
                            self.begin_value_edit(path, window, cx);
                        }
                        self.finish_scripted_edit(&text, cx);
                    }
                }
            }
            "menu-open" => {
                if let Some(path) = script_path(rest) {
                    self.open_menu(path, gpui::point(px(120.0), px(120.0)), window, cx);
                }
            }
            "menu" => {
                // Runs the entry with this label from the menu of the cursor row.
                let path = self.cursor.clone().unwrap_or_default();
                let entries = self.menu_entries(&path);
                match entries.iter().find(|e| e.cmd.is_some() && e.label == rest) {
                    Some(entry) => {
                        if let Some(cmd) = entry.cmd {
                            self.run_menu(cmd, window, cx);
                        }
                    }
                    None => eprintln!("[script] json: no menu entry {rest:?}"),
                }
            }
            "drop" => {
                // drop <from;from> <target> <before|into|after>
                let mut parts = rest.split(' ');
                let from: Option<Vec<JsonPath>> = parts
                    .next()
                    .unwrap_or("")
                    .split(';')
                    .map(script_path)
                    .collect();
                let target = parts.next().and_then(script_path);
                let slot = match parts.next().unwrap_or("into") {
                    "before" => DropSlot::Before,
                    "after" => DropSlot::After,
                    _ => DropSlot::Into,
                };
                if let (Some(paths), Some(target)) = (from, target) {
                    let dragged = DragNodes {
                        paths,
                        label: String::new(),
                    };
                    self.drop_nodes(&dragged, target, slot, cx);
                }
            }
            "sort" => {
                // sort <path> <property|-> <asc|desc>
                let mut parts = rest.split(' ');
                let path = parts.next().and_then(script_path).unwrap_or_default();
                let property = parts.next().unwrap_or("-");
                let descending = parts.next() == Some("desc");
                self.open_sort_dialog(path, cx);
                if let Some(Dialog::Sort(d)) = self.dialog.as_mut() {
                    d.property = if property == "-" {
                        String::new()
                    } else {
                        property.to_string()
                    };
                    d.descending = descending;
                }
                self.apply_sort(window, cx);
            }
            "sort-dialog" => {
                let path = script_path(rest).unwrap_or_default();
                self.open_sort_dialog(path, cx);
            }
            "sort-all-keys" => self.sort_all_keys(cx),
            "sort-all-lists" => self.sort_all_lists(cx),
            "sort-column" => {
                if let Ok(ix) = rest.parse::<usize>() {
                    self.sort_by_column(ix, cx);
                }
            }
            "transform" => {
                // transform <path|root> <jsonquery|jmespath|jsonpath> <query...>
                let mut parts = rest.splitn(3, ' ');
                let path = parts.next().and_then(script_path).unwrap_or_default();
                let language = parts
                    .next()
                    .and_then(Language::from_id)
                    .unwrap_or(Language::JsonQuery);
                let query = parts.next().unwrap_or("").to_string();
                self.open_transform_dialog(path, window, cx);
                if let Some(Dialog::Transform(d)) = self.dialog.as_mut() {
                    d.language = language;
                    let editor = d.query.clone();
                    editor.update(cx, |e, cx| e.set_text(&query, cx));
                }
                self.run_transform(cx);
            }
            "transform-apply" => self.apply_transform(window, cx),
            "dialog-close" => self.close_dialog(window, cx),
            "search" => {
                self.search_editor.update(cx, |e, cx| e.set_text(rest, cx));
                self.query = rest.to_string();
                self.search_dirty = true;
                self.search_active = 0;
                if self.mode == Mode::Text {
                    self.sync_text_search(cx);
                } else if self.mode == Mode::Tree {
                    self.refresh_tree();
                } else {
                    self.refresh_table();
                }
            }
            "next" => self.step_hit(true, cx),
            "prev" => self.step_hit(false, cx),
            "replace" => {
                self.replace_editor.update(cx, |e, cx| e.set_text(rest, cx));
                self.replace_current(cx);
            }
            "replace-all" => {
                self.replace_editor.update(cx, |e, cx| e.set_text(rest, cx));
                self.replace_all(cx);
            }
            "compare-text" => {}
            _ => eprintln!("[script] json: unknown command {spec:?}"),
        }
        cx.notify();
    }

    /// Types `text` into the open inline editor and presses Enter.
    fn finish_scripted_edit(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(input) = self.edit.as_ref().map(|e| e.input.clone()) else {
            return;
        };
        input.update(cx, |editor, cx| editor.set_text(text, cx));
        self.commit_edit(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(text: &str) -> String {
        parse(text).expect("parses").to_compact()
    }

    #[test]
    fn big_integers_and_number_spelling_survive() {
        assert_eq!(round_trip("12345678901234567890"), "12345678901234567890");
        assert_eq!(round_trip("1.0"), "1.0");
        assert_eq!(round_trip("1e400"), "1e400");
        assert_eq!(round_trip("-0.0"), "-0.0");
        assert_eq!(round_trip("1E+5"), "1E+5");
        assert_eq!(
            round_trip(r#"{"id":12345678901234567890,"price":1.0,"big":1e400}"#),
            r#"{"id":12345678901234567890,"price":1.0,"big":1e400}"#
        );
        let pretty = parse("[12345678901234567890, 1.0]")
            .unwrap()
            .to_pretty("  ");
        assert_eq!(pretty, "[\n  12345678901234567890,\n  1.0\n]");
    }

    #[test]
    fn keys_keep_order_and_duplicates() {
        let v = parse(r#"{"z":1,"a":2,"z":3}"#).unwrap();
        assert_eq!(v.to_compact(), r#"{"z":1,"a":2,"z":3}"#);
        assert_eq!(v.key_at(&[2]), Some("z"));
    }

    #[test]
    fn pretty_is_two_spaces_and_compact_has_no_space() {
        let v = parse(r#"{"a":[1,{"b":null}],"c":{},"d":[]}"#).unwrap();
        assert_eq!(
            v.to_pretty("  "),
            "{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    }\n  ],\n  \"c\": {},\n  \"d\": []\n}"
        );
        assert_eq!(v.to_compact(), r#"{"a":[1,{"b":null}],"c":{},"d":[]}"#);
    }

    #[test]
    fn strict_rejects_what_repair_fixes() {
        for bad in [
            "[1,2,]",
            "{\"a\":1,}",
            "{'a':1}",
            "{a:1}",
            "{\"a\":1 // note\n}",
            "/* c */ {\"a\":1}",
            "{\"a\":01}",
            "{\"a\":1} x",
            "",
        ] {
            assert!(parse(bad).is_err(), "strict should reject {bad:?}");
        }
        let fixed =
            parse_lenient("{\n  // comment\n  a: 'it\\'s', /* block */\n  \"list\": [1, 2,],\n}")
                .expect("lenient parse");
        assert_eq!(fixed.to_compact(), r#"{"a":"it's","list":[1,2]}"#);
        let big = parse_lenient("{'id': 12345678901234567890,}").unwrap();
        assert_eq!(big.to_compact(), r#"{"id":12345678901234567890}"#);
    }

    #[test]
    fn errors_report_line_and_column() {
        let e = parse("{\n  \"a\": x\n}").unwrap_err();
        assert_eq!((e.line, e.column), (2, 8));
        assert!(e.to_string().starts_with("line 2, column 8: "));
        let end = parse("[1, 2").unwrap_err();
        assert_eq!(end.message, "Unexpected end of input");
        let trailing = parse("[1,]").unwrap_err();
        assert!(trailing.message.contains("Trailing comma"));
        assert!(parse("{\"a\":1 // x\n}")
            .unwrap_err()
            .message
            .starts_with("Comments are not allowed"));
        let unterminated = parse("\"abc").unwrap_err();
        assert_eq!((unterminated.line, unterminated.column), (1, 1));
    }

    #[test]
    fn strings_escape_and_unescape() {
        let v = parse(r#""a\"b\\c\n\u0001é😀\ud83d\ude00\/""#).unwrap();
        assert_eq!(v, Value::String("a\"b\\c\n\u{1}é😀😀/".to_string()));
        assert_eq!(v.to_compact(), r#""a\"b\\c\n\u0001é😀😀/""#);
        assert!(parse("\"\\ud83d\"").is_err());
        assert_eq!(
            parse_lenient("\"\\ud83d\"").unwrap(),
            Value::String("\u{FFFD}".into())
        );
        assert!(parse("\"raw\nnewline\"").is_err());
        assert_eq!(
            parse_lenient("\"raw\nnewline\"").unwrap().to_compact(),
            r#""raw\nnewline""#
        );
    }

    #[test]
    fn style_detection_keeps_file_shape() {
        assert_eq!(Style::detect("{\n\t\"a\": 1\n}\n").indent, "\t");
        assert_eq!(Style::detect("{\n    \"a\": 1\n}").indent, "    ");
        assert_eq!(Style::detect("{}").indent, "  ");
        let crlf = Style::detect("{\r\n  \"a\": 1\r\n}\r\n");
        assert!(crlf.crlf && crlf.final_newline);
        assert_eq!(crlf.to_file_text("a\nb\n"), "a\r\nb\r\n");
        let v = parse("{\"a\":1}").unwrap();
        assert_eq!(
            Style {
                indent: "\t".into(),
                crlf: false,
                final_newline: true
            }
            .render(&v),
            "{\n\t\"a\": 1\n}\n"
        );
    }

    #[test]
    fn path_get_set_delete() {
        let mut v = parse(r#"{"users":[{"id":12345678901234567890}],"n":1.0}"#).unwrap();
        assert_eq!(
            v.get(&[0, 0, 0]).map(|x| x.to_compact()),
            Some("12345678901234567890".into())
        );
        assert_eq!(v.pointer_path("/users/0/id"), Some(vec![0, 0, 0]));
        assert_eq!(v.pointer_path("/nope"), None);
        v.set(&[1], Value::Number("2.50".into())).unwrap();
        assert_eq!(
            v.to_compact(),
            r#"{"users":[{"id":12345678901234567890}],"n":2.50}"#
        );
        let removed = v.delete(&[0]).unwrap();
        assert_eq!(removed.kind(), Kind::Array);
        assert_eq!(v.to_compact(), r#"{"n":2.50}"#);
        assert!(v.delete(&[]).is_err());
        assert!(v.delete(&[7]).is_err());
        assert!(v.set(&[9, 9], Value::Null).is_err());
    }

    #[test]
    fn insert_rename_duplicate() {
        let mut v = parse(r#"{"a":1,"b":[10]}"#).unwrap();
        let p = v.insert_entry(&[], 1, "x", Value::Bool(true)).unwrap();
        assert_eq!(p, vec![1]);
        assert!(v.insert_entry(&[], 0, "a", Value::Null).is_err());
        assert_eq!(v.to_compact(), r#"{"a":1,"x":true,"b":[10]}"#);

        v.rename_key(&[1], "y").unwrap();
        assert!(v.rename_key(&[1], "a").is_err());
        assert_eq!(v.key_at(&[1]), Some("y"));

        let item = v.insert_item(&[2], 0, Value::String("s".into())).unwrap();
        assert_eq!(item, vec![2, 0]);
        assert!(v.insert_item(&[2], 9, Value::Null).is_err());
        assert!(v.insert_item(&[0], 0, Value::Null).is_err());

        let copy = v.duplicate(&[0]).unwrap();
        assert_eq!(copy, vec![1]);
        assert_eq!(v.key_at(&[1]), Some("a copy"));
        let dup_again = v.duplicate(&[0]).unwrap();
        assert_eq!(v.key_at(&dup_again), Some("a copy 2"));
        let b = v.pointer_path("/b").unwrap();
        let dup_item = v.duplicate(&[b[0], 0]).unwrap();
        assert_eq!(dup_item, vec![b[0], 1]);
        assert!(v.duplicate(&[]).is_err());

        v.put_key(&[], "a", Value::Number("7".into())).unwrap();
        v.put_key(&[], "new", Value::Null).unwrap();
        assert_eq!(v.member("a"), Some(&Value::Number("7".into())));
        assert_eq!(v.member("new"), Some(&Value::Null));
        assert!(v.put_key(&[2], "k", Value::Null).is_err());
    }

    #[test]
    fn sorting() {
        let mut v = parse(r#"{"b":{"d":1,"c":2},"a":[3,1,{"z":1,"y":2}]}"#).unwrap();
        v.sort_keys(true);
        assert_eq!(
            v.to_compact(),
            r#"{"a":[3,1,{"y":2,"z":1}],"b":{"c":2,"d":1}}"#
        );
        v.sort_arrays(true);
        assert_eq!(
            v.to_compact(),
            r#"{"a":[1,3,{"y":2,"z":1}],"b":{"c":2,"d":1}}"#
        );

        let mut mixed = parse(r#"[ "b", 10, null, true, 9, "a", [], {} ]"#).unwrap();
        mixed.sort_arrays(false);
        assert_eq!(mixed.to_compact(), r#"[null,true,9,10,"a","b",[],{}]"#);

        let mut flat = parse(r#"{"b":1,"a":{"d":1,"c":2}}"#).unwrap();
        flat.sort_keys(false);
        assert_eq!(flat.to_compact(), r#"{"a":{"d":1,"c":2},"b":1}"#);
    }

    #[test]
    fn container_paths_and_value_text() {
        let v = parse(r#"{"a":[{}],"b":1}"#).unwrap();
        assert_eq!(v.container_paths(), vec![vec![], vec![0], vec![0, 0]]);
        assert_eq!(
            parse_value_text(" 12345678901234567890 ")
                .unwrap()
                .to_compact(),
            "12345678901234567890"
        );
        assert_eq!(
            parse_value_text("hello").unwrap(),
            Value::String("hello".into())
        );
        assert_eq!(
            parse_value_text("\"x\"").unwrap(),
            Value::String("x".into())
        );
        assert_eq!(parse_value_text("true").unwrap(), Value::Bool(true));
        assert!(parse_value_text("{oops").is_err());
        assert!(parse_value_text("   ").is_err());
        assert_eq!(Value::number("1.0"), Some(Value::Number("1.0".into())));
        assert_eq!(Value::number("01"), None);
    }

    #[test]
    fn preview_text() {
        assert_eq!(preview_of(&parse("{}").unwrap()), "{}");
        assert_eq!(preview_of(&parse("[1]").unwrap()), "[ 1 item ]");
        assert_eq!(
            preview_of(&parse(r#"{"a":1,"b":2}"#).unwrap()),
            "{ 2 keys }"
        );
        assert_eq!(
            preview_of(&Value::String("x".repeat(300))).chars().count(),
            MAX_PREVIEW + 1
        );
    }

    #[test]
    fn filter_keeps_ancestors_of_matches() {
        let doc = parse(r#"{"users":[{"name":"Ann"},{"name":"Bob"}],"x":{"y":1}}"#).unwrap();
        let expanded = HashSet::new();
        let mut rows = Vec::new();
        let mut hits = 0;
        walk_rows(
            &doc,
            &expanded,
            &mut vec![],
            0,
            None,
            None,
            Some("bob"),
            &mut rows,
            &mut hits,
        );
        assert_eq!(hits, 1);
        let paths: Vec<JsonPath> = rows.iter().map(|r| r.path.clone()).collect();
        assert_eq!(paths, vec![vec![], vec![0], vec![0, 1], vec![0, 1, 0]]);
        assert!(
            rows.iter()
                .find(|r| r.path == vec![0, 1, 0])
                .unwrap()
                .matched
        );
    }
}
