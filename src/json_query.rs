//! Three JSON query languages over the editor's [`Value`] type.
//!
//! - **JSON Query** (<https://jsonquery.org>, the default language of
//!   vanilla-jsoneditor): `.a.b` access, `|` pipes, functions such as `filter`,
//!   `sort`, `pick`, `groupBy`.
//! - **JMESPath** (<https://jmespath.org/specification.html>): the full
//!   specification, including projections, slices, multi-selects, expression
//!   references and all built-in functions.
//! - **JSONPath** (RFC 9535): `$`-rooted paths, descendant segments, filters and
//!   the `length`, `count`, `match`, `search` and `value` functions.
//!
//! [`run`] evaluates a query and returns the result as a [`Value`].
//! [`wizard_query`] writes the query text for the "Filter / Sort / Pick" form,
//! and [`wizard_fields`] lists the property paths of an array of objects for
//! that form's dropdowns.
//!
//! Limits: nesting is capped at 64 levels and queries at 600 tokens (1500
//! characters for JSONPath); anything beyond returns `Err`. Errors never panic.
//! The wizard and [`wizard_fields`] split property paths on `.`, so keys that
//! contain a dot cannot be addressed by them (write such queries by hand).

use std::cmp::Ordering;
use std::collections::HashSet;

use crate::json_view::{compare_values, parse, Value};

/// Maximum nesting of parentheses, brackets, calls and filter expressions.
const MAX_DEPTH: usize = 64;
/// Maximum number of tokens in a JSON Query or JMESPath query.
const MAX_TOKENS: usize = 600;
/// Maximum number of characters in a JSONPath query.
const MAX_CHARS: usize = 1500;

/// The query language a query is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    /// JSON Query (jsonquery.org).
    JsonQuery,
    /// JMESPath (jmespath.org).
    JmesPath,
    /// JSONPath (RFC 9535).
    JsonPath,
}

impl Language {
    /// Every language, in menu order.
    pub const ALL: [Language; 3] = [Language::JsonQuery, Language::JmesPath, Language::JsonPath];

    /// Stable identifier for settings files.
    pub fn id(self) -> &'static str {
        match self {
            Language::JsonQuery => "jsonquery",
            Language::JmesPath => "jmespath",
            Language::JsonPath => "jsonpath",
        }
    }

    /// Name shown in the UI.
    pub fn label(self) -> &'static str {
        match self {
            Language::JsonQuery => "JSON Query",
            Language::JmesPath => "JMESPath",
            Language::JsonPath => "JSONPath",
        }
    }

    /// The language with this [`id`](Language::id), if any.
    pub fn from_id(id: &str) -> Option<Language> {
        Language::ALL.into_iter().find(|lang| lang.id() == id)
    }

    /// The query that returns the input unchanged.
    pub fn default_query(self) -> &'static str {
        match self {
            Language::JsonQuery => ".",
            Language::JmesPath => "@",
            Language::JsonPath => "$",
        }
    }
}

/// Comparison operator used by the wizard's filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterOp {
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
}

impl FilterOp {
    /// Every operator, in menu order.
    pub const ALL: [FilterOp; 6] = [
        FilterOp::Eq,
        FilterOp::Ne,
        FilterOp::Lt,
        FilterOp::Le,
        FilterOp::Gt,
        FilterOp::Ge,
    ];

    /// The operator as written in all three languages.
    pub fn symbol(self) -> &'static str {
        match self {
            FilterOp::Eq => "==",
            FilterOp::Ne => "!=",
            FilterOp::Lt => "<",
            FilterOp::Le => "<=",
            FilterOp::Gt => ">",
            FilterOp::Ge => ">=",
        }
    }
}

/// The state of the "Filter / Sort / Pick" form.
#[derive(Clone, Debug, Default)]
pub struct Wizard {
    /// Keep items where `path <op> value`. The path is `""` for the item itself.
    /// The value is unquoted when it is a number, `true`, `false` or `null`,
    /// and a string otherwise.
    pub filter: Option<(String, FilterOp, String)>,
    /// Sort by the property at `path` (`""` for the item itself); `true` means descending.
    pub sort: Option<(String, bool)>,
    /// Property paths to keep. `""` entries are ignored.
    pub pick: Vec<String>,
}

/// Runs `query` against `input`.
///
/// Returns the result, or a short human-readable message. Syntax errors include
/// the position of the problem. Results are plain [`Value`]s; numbers computed by
/// a query use the shortest JSON spelling (`3`, `0.5`).
pub fn run(lang: Language, query: &str, input: &Value) -> Result<Value, String> {
    if query.trim().is_empty() {
        return Err("Enter a query".to_string());
    }
    match lang {
        Language::JsonQuery => jsonquery::run(query, input),
        Language::JmesPath => jmespath::run(query, input),
        Language::JsonPath => jsonpath::run(query, input),
    }
}

/// Builds the query text for the wizard in the given language. The text is
/// accepted by [`run`] for the same language.
///
/// JSONPath supports only the filter: `sort` and `pick` are ignored because
/// RFC 9535 has no sorting and no way to project a union of paths.
pub fn wizard_query(lang: Language, wizard: &Wizard) -> String {
    match lang {
        Language::JsonQuery => wizard::jsonquery(wizard),
        Language::JmesPath => wizard::jmespath(wizard),
        Language::JsonPath => wizard::jsonpath(wizard),
    }
}

/// Property paths of the objects in an array, for the wizard's dropdowns.
///
/// Nested objects are expanded so that paths have at most three segments
/// (`a.b.c`). Paths appear in first-seen order without duplicates. Returns an
/// empty list unless `input` is an array whose items are all objects.
pub fn wizard_fields(input: &Value) -> Vec<String> {
    let Value::Array(items) = input else {
        return Vec::new();
    };
    if items.iter().any(|item| !matches!(item, Value::Object(_))) {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        collect_fields(item, "", 0, &mut seen, &mut out);
    }
    out
}

fn collect_fields(
    object: &Value,
    prefix: &str,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let Value::Object(entries) = object else {
        return;
    };
    for (key, value) in entries {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            Value::Object(inner) if depth + 1 < 3 && !inner.is_empty() => {
                collect_fields(value, &path, depth + 1, seen, out);
            }
            _ => {
                if seen.insert(path.clone()) {
                    out.push(path);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn too_deep() -> String {
    "Query is nested too deeply".to_string()
}

fn too_long() -> String {
    "Query is too long".to_string()
}

fn syntax(pos: usize, message: &str) -> String {
    format!("Syntax error at position {}: {message}", pos + 1)
}

/// Shortest JSON spelling of a finite number: `3` rather than `3.0`.
fn number_text(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

/// A computed number as a value. Infinite and NaN results are errors.
fn number_value(f: f64) -> Result<Value, String> {
    if f.is_finite() {
        Ok(Value::Number(number_text(f)))
    } else {
        Err("The result is not a finite number".to_string())
    }
}

/// The number held by a value, if it is a finite number.
fn number_of(value: &Value) -> Option<f64> {
    match value {
        Value::Number(text) => text.parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

/// Deep equality. Numbers compare by value (`1` equals `1.0`), object key order
/// does not matter.
fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => match (number_of(a), number_of(b)) {
            (Some(p), Some(q)) => p == q,
            _ => x == y,
        },
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_equal(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter().all(|(k, v)| {
                    y.iter()
                        .find(|(k2, _)| k2 == k)
                        .is_some_and(|(_, w)| json_equal(v, w))
                })
        }
        _ => false,
    }
}

/// Reads a JSON string literal (with its quotes) starting at `chars[start]`.
/// Returns the decoded text and the index just past the closing quote.
fn read_json_string(chars: &[char], start: usize) -> Result<(String, usize), String> {
    let mut end = start + 1;
    loop {
        match chars.get(end) {
            None => return Err("Unterminated string".to_string()),
            Some(&'"') => break,
            Some(&'\\') => end += 2,
            Some(_) => end += 1,
        }
    }
    let raw: String = chars.get(start..=end).unwrap_or_default().iter().collect();
    match parse(&raw) {
        Ok(Value::String(text)) => Ok((text, end + 1)),
        _ => Err("Invalid string escape".to_string()),
    }
}

/// Names that may be written after a dot without quotes.
fn is_simple_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Key names for `pick`: the last segment of each path, or the full dotted
/// path for every entry when two last segments collide.
fn pick_key_names(paths: &[Vec<String>]) -> Vec<String> {
    let last: Vec<String> = paths
        .iter()
        .map(|p| p.last().cloned().unwrap_or_default())
        .collect();
    let unique = last
        .iter()
        .all(|name| last.iter().filter(|other| *other == name).count() == 1);
    paths
        .iter()
        .zip(last.iter())
        .map(
            |(path, name)| {
                if unique {
                    name.clone()
                } else {
                    path.join(".")
                }
            },
        )
        .collect()
}

/// Splits a wizard property path (`a.b`) into segments (`""` has none).
fn split_path(path: &str) -> Vec<String> {
    if path.is_empty() {
        Vec::new()
    } else {
        path.split('.').map(str::to_string).collect()
    }
}

/// Stdlib-only backtracking regular expressions, shared by JSON Query and JSONPath.
///
/// Supported: literals, `.`, classes `[...]` with ranges, `\d \w \s` and their
/// negations, `\b \B`, `^ $`, alternation, groups (capturing `(...)`, named
/// `(?<name>...)`, and non-capturing `(?:...)`), quantifiers `* + ? {n} {n,} {n,m}`
/// (greedy and lazy), and escapes `\n \r \t \f \v \0` and escaped punctuation.
/// Flags: `i` ignore case, `m` multi-line anchors, `s` dot matches line breaks.
/// Lookaround, backreferences and Unicode property escapes are not supported.
mod regex {
    /// Steps allowed per search before giving up (guards against blow-up).
    const STEP_LIMIT: usize = 2_000_000;
    /// Recursion allowed per search (guards the call stack).
    const DEPTH_LIMIT: usize = 1_000;
    /// Largest accepted `{n,m}` count.
    const MAX_REPEAT: u64 = 1_000;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Item {
        Ch(char),
        Range(char, char),
        Digit,
        Word,
        Space,
    }

    #[derive(Debug, Clone, Copy)]
    struct Rep {
        min: u32,
        max: Option<u32>,
        greedy: bool,
    }

    #[derive(Debug, Clone)]
    enum Node {
        Empty,
        Char(char),
        Any,
        Class {
            items: Vec<Item>,
            negated: bool,
        },
        Start,
        End,
        WordBoundary(bool),
        Seq(Vec<Node>),
        Alt(Vec<Node>),
        /// Capturing group; `index` is 1-based.
        Group {
            index: usize,
            node: Box<Node>,
        },
        Repeat {
            node: Box<Node>,
            rep: Rep,
        },
    }

    /// A compiled pattern.
    #[derive(Debug, Clone)]
    pub(super) struct Regex {
        root: Node,
        icase: bool,
        multiline: bool,
        dotall: bool,
        groups: usize,
        names: Vec<(String, usize)>,
    }

    /// One successful match. Positions are character indexes; `groups[i]` is
    /// capture `i + 1`, or `None` when that group did not take part.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) struct Match {
        pub(super) start: usize,
        pub(super) end: usize,
        pub(super) groups: Vec<Option<(usize, usize)>>,
    }

    /// Compiles `pattern`. Flags: `i`, `m`, `s` (see the module docs).
    pub(super) fn compile(pattern: &str, flags: &str) -> Result<Regex, String> {
        let mut re = Regex {
            root: Node::Empty,
            icase: false,
            multiline: false,
            dotall: false,
            groups: 0,
            names: Vec::new(),
        };
        for flag in flags.chars() {
            match flag {
                'i' => re.icase = true,
                'm' => re.multiline = true,
                's' => re.dotall = true,
                other => return Err(format!("Unknown regex flag '{other}'")),
            }
        }
        let chars: Vec<char> = pattern.chars().collect();
        let mut parser = Parser {
            chars: &chars,
            pos: 0,
            depth: 0,
            groups: 0,
            names: Vec::new(),
        };
        re.root = parser.parse_alt()?;
        if parser.pos < chars.len() {
            return Err("Unmatched ')' in regular expression".to_string());
        }
        re.groups = parser.groups;
        re.names = parser.names;
        Ok(re)
    }

    impl Regex {
        /// Number of capturing groups.
        pub(super) fn group_count(&self) -> usize {
            self.groups
        }

        /// Named groups and their 1-based indexes.
        pub(super) fn names(&self) -> &[(String, usize)] {
            &self.names
        }

        /// Whether the pattern matches somewhere in `text`, or the whole of it
        /// when `full` is set.
        pub(super) fn is_match(&self, text: &str, full: bool) -> Result<bool, String> {
            let chars: Vec<char> = text.chars().collect();
            Ok(self.search(&chars, 0, full)?.is_some())
        }

        /// The first match starting at or after `from`. With `full`, only a match
        /// covering all of `chars` counts (and only from position 0).
        pub(super) fn search(
            &self,
            chars: &[char],
            from: usize,
            full: bool,
        ) -> Result<Option<Match>, String> {
            let len = chars.len();
            let mut m = Matcher {
                text: chars,
                icase: self.icase,
                multiline: self.multiline,
                dotall: self.dotall,
                steps: 0,
                depth: 0,
                exhausted: false,
                caps: vec![None; self.groups + 1],
            };
            let starts: Vec<usize> = if full {
                if from == 0 {
                    vec![0]
                } else {
                    Vec::new()
                }
            } else {
                (from..=len).collect()
            };
            for start in starts {
                for slot in m.caps.iter_mut() {
                    *slot = None;
                }
                let mut end_found: Option<(usize, Vec<_>)> = None;
                let ok = m.run(&self.root, start, &mut |mm: &mut Matcher<'_>, p: usize| {
                    if full && p != len {
                        return false;
                    }
                    end_found = Some((p, mm.caps[1..].to_vec()));
                    true
                });
                if ok {
                    if let Some((end, groups)) = end_found {
                        return Ok(Some(Match { start, end, groups }));
                    }
                }
            }
            if m.exhausted {
                Err("Regular expression is too complex for this text".to_string())
            } else {
                Ok(None)
            }
        }
    }

    struct Parser<'a> {
        chars: &'a [char],
        pos: usize,
        depth: usize,
        groups: usize,
        names: Vec<(String, usize)>,
    }

    impl Parser<'_> {
        fn peek(&self) -> Option<char> {
            self.chars.get(self.pos).copied()
        }

        fn parse_alt(&mut self) -> Result<Node, String> {
            let mut alts = vec![self.parse_seq()?];
            while self.peek() == Some('|') {
                self.pos += 1;
                alts.push(self.parse_seq()?);
            }
            if alts.len() == 1 {
                Ok(alts.remove(0))
            } else {
                Ok(Node::Alt(alts))
            }
        }

        fn parse_seq(&mut self) -> Result<Node, String> {
            let mut items = Vec::new();
            while let Some(c) = self.peek() {
                if c == '|' || c == ')' {
                    break;
                }
                let atom = self.parse_atom()?;
                items.push(self.parse_quantifier(atom)?);
            }
            Ok(Node::Seq(items))
        }

        fn parse_atom(&mut self) -> Result<Node, String> {
            let Some(c) = self.peek() else {
                return Err("Unexpected end of regular expression".to_string());
            };
            self.pos += 1;
            Ok(match c {
                '.' => Node::Any,
                '^' => Node::Start,
                '$' => Node::End,
                '(' => self.parse_group()?,
                '[' => self.parse_class()?,
                '\\' => self.parse_escape()?,
                '*' | '+' | '?' => return Err("Nothing to repeat in regular expression".into()),
                c => Node::Char(c),
            })
        }

        /// The part after `(`: capturing, named, or non-capturing.
        fn parse_group(&mut self) -> Result<Node, String> {
            let mut name = None;
            let mut capture = true;
            if self.peek() == Some('?') {
                match self.chars.get(self.pos + 1).copied() {
                    Some(':') => {
                        self.pos += 2;
                        capture = false;
                    }
                    Some('<') if !matches!(self.chars.get(self.pos + 2), Some('=' | '!')) => {
                        self.pos += 2;
                        let start = self.pos;
                        while self
                            .peek()
                            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                        {
                            self.pos += 1;
                        }
                        if self.pos == start || self.peek() != Some('>') {
                            return Err("Invalid group name in regular expression".into());
                        }
                        name = Some(self.chars[start..self.pos].iter().collect::<String>());
                        self.pos += 1;
                    }
                    _ => return Err("Unsupported group syntax in regular expression".into()),
                }
            }
            let index = if capture {
                self.groups += 1;
                self.groups
            } else {
                0
            };
            if let Some(name) = name {
                if self.names.iter().any(|(n, _)| *n == name) {
                    return Err("Duplicate group name in regular expression".into());
                }
                self.names.push((name, index));
            }
            self.depth += 1;
            if self.depth > super::MAX_DEPTH {
                return Err("Regular expression is nested too deeply".into());
            }
            let inner = self.parse_alt()?;
            self.depth -= 1;
            if self.peek() != Some(')') {
                return Err("Missing ')' in regular expression".into());
            }
            self.pos += 1;
            Ok(if capture {
                Node::Group {
                    index,
                    node: Box::new(inner),
                }
            } else {
                inner
            })
        }

        fn parse_escape(&mut self) -> Result<Node, String> {
            let Some(c) = self.peek() else {
                return Err("Regular expression ends with a backslash".into());
            };
            self.pos += 1;
            Ok(match c {
                'd' => class(vec![Item::Digit], false),
                'D' => class(vec![Item::Digit], true),
                'w' => class(vec![Item::Word], false),
                'W' => class(vec![Item::Word], true),
                's' => class(vec![Item::Space], false),
                'S' => class(vec![Item::Space], true),
                'b' => Node::WordBoundary(true),
                'B' => Node::WordBoundary(false),
                c => Node::Char(escape_char(c)?),
            })
        }

        fn parse_class(&mut self) -> Result<Node, String> {
            let negated = self.peek() == Some('^');
            if negated {
                self.pos += 1;
            }
            let mut items = Vec::new();
            loop {
                let Some(c) = self.peek() else {
                    return Err("Missing ']' in regular expression".into());
                };
                self.pos += 1;
                if c == ']' {
                    break;
                }
                let lo = if c == '\\' {
                    let Some(e) = self.peek() else {
                        return Err("Regular expression ends with a backslash".into());
                    };
                    self.pos += 1;
                    match e {
                        'd' => {
                            items.push(Item::Digit);
                            continue;
                        }
                        'w' => {
                            items.push(Item::Word);
                            continue;
                        }
                        's' => {
                            items.push(Item::Space);
                            continue;
                        }
                        'D' | 'W' | 'S' => {
                            return Err("Negated escapes inside [] are not supported".into());
                        }
                        e => escape_char(e)?,
                    }
                } else {
                    c
                };
                let is_range = self.peek() == Some('-')
                    && self.chars.get(self.pos + 1).is_some_and(|&n| n != ']');
                if is_range {
                    self.pos += 1;
                    let Some(h) = self.peek() else {
                        return Err("Missing ']' in regular expression".into());
                    };
                    self.pos += 1;
                    let hi = if h == '\\' {
                        let Some(e) = self.peek() else {
                            return Err("Regular expression ends with a backslash".into());
                        };
                        self.pos += 1;
                        escape_char(e)?
                    } else {
                        h
                    };
                    if hi < lo {
                        return Err("Range out of order in regular expression".into());
                    }
                    items.push(Item::Range(lo, hi));
                } else {
                    items.push(Item::Ch(lo));
                }
            }
            Ok(Node::Class { items, negated })
        }

        fn parse_quantifier(&mut self, node: Node) -> Result<Node, String> {
            let (min, max) = match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    (0, None)
                }
                Some('+') => {
                    self.pos += 1;
                    (1, None)
                }
                Some('?') => {
                    self.pos += 1;
                    (0, Some(1))
                }
                Some('{') => match self.try_braces()? {
                    Some(bounds) => bounds,
                    None => return Ok(node),
                },
                _ => return Ok(node),
            };
            let greedy = if self.peek() == Some('?') {
                self.pos += 1;
                false
            } else {
                true
            };
            if max.is_some_and(|m| m < min) {
                return Err("Repeat range out of order in regular expression".into());
            }
            Ok(Node::Repeat {
                node: Box::new(node),
                rep: Rep { min, max, greedy },
            })
        }

        /// `{n}`, `{n,}` or `{n,m}` at the current position. `Ok(None)` (and no
        /// movement) when the braces are not a quantifier, so `{` is literal.
        fn try_braces(&mut self) -> Result<Option<(u32, Option<u32>)>, String> {
            let Some(rel) = self.chars[self.pos..].iter().position(|&c| c == '}') else {
                return Ok(None);
            };
            let close = self.pos + rel;
            let body: String = self.chars[self.pos + 1..close].iter().collect();
            let (min_text, max_text): (&str, Option<&str>) = match body.split_once(',') {
                Some((a, b)) => (a, if b.is_empty() { None } else { Some(b) }),
                None => (body.as_str(), Some(body.as_str())),
            };
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            if !digits(min_text) || max_text.is_some_and(|m| !digits(m)) {
                return Ok(None);
            }
            self.pos = close + 1;
            let min = bounded(min_text)?;
            let max = match max_text {
                Some(m) => Some(bounded(m)?),
                None => None,
            };
            if max.is_some_and(|m| m < min) {
                return Err("Repeat range out of order in regular expression".into());
            }
            Ok(Some((min, max)))
        }
    }

    fn bounded(text: &str) -> Result<u32, String> {
        let n: u64 = text
            .parse()
            .map_err(|_| "Repeat count is too large".to_string())?;
        if n > MAX_REPEAT {
            return Err("Repeat count is too large".to_string());
        }
        Ok(n as u32)
    }

    fn class(items: Vec<Item>, negated: bool) -> Node {
        Node::Class { items, negated }
    }

    fn escape_char(c: char) -> Result<char, String> {
        Ok(match c {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'f' => '\u{c}',
            'v' => '\u{b}',
            '0' => '\0',
            c if c.is_ascii_alphanumeric() => {
                return Err(format!("Unsupported escape \\{c} in regular expression"));
            }
            c => c,
        })
    }

    fn is_word(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '_'
    }

    fn item_hit(item: Item, c: char) -> bool {
        match item {
            Item::Ch(x) => x == c,
            Item::Range(lo, hi) => (lo..=hi).contains(&c),
            Item::Digit => c.is_ascii_digit(),
            Item::Word => is_word(c),
            Item::Space => c.is_whitespace(),
        }
    }

    fn lower(c: char) -> char {
        c.to_lowercase().next().unwrap_or(c)
    }

    type Cont<'k, 't> = &'k mut dyn FnMut(&mut Matcher<'t>, usize) -> bool;

    struct Matcher<'t> {
        text: &'t [char],
        icase: bool,
        multiline: bool,
        dotall: bool,
        steps: usize,
        depth: usize,
        exhausted: bool,
        /// Capture slots; index 0 is unused so that slot `i` is group `i`.
        caps: Vec<Option<(usize, usize)>>,
    }

    impl<'t> Matcher<'t> {
        /// Matches `node` at `pos`, then calls `k` with the end position. Returns
        /// true as soon as `k` accepts. Backtracks by returning false.
        fn run(&mut self, node: &Node, pos: usize, k: Cont<'_, 't>) -> bool {
            self.steps += 1;
            if self.steps > STEP_LIMIT || self.depth > DEPTH_LIMIT {
                self.exhausted = true;
                return false;
            }
            self.depth += 1;
            let found = self.step(node, pos, k);
            self.depth -= 1;
            found
        }

        fn step(&mut self, node: &Node, pos: usize, k: Cont<'_, 't>) -> bool {
            let len = self.text.len();
            match node {
                Node::Empty => k(self, pos),
                Node::Char(_) | Node::Any | Node::Class { .. } => {
                    pos < len && self.single(node, self.text[pos]) && k(self, pos + 1)
                }
                Node::Start => {
                    let at_start = pos == 0 || (self.multiline && self.text[pos - 1] == '\n');
                    at_start && k(self, pos)
                }
                Node::End => {
                    let at_end = pos == len || (self.multiline && self.text[pos] == '\n');
                    at_end && k(self, pos)
                }
                Node::WordBoundary(want) => {
                    let before = pos > 0 && is_word(self.text[pos - 1]);
                    let after = pos < len && is_word(self.text[pos]);
                    (before != after) == *want && k(self, pos)
                }
                Node::Seq(items) => self.seq(items, 0, pos, k),
                Node::Alt(alts) => {
                    for alt in alts {
                        if self.run(alt, pos, k) {
                            return true;
                        }
                    }
                    false
                }
                Node::Group { index, node: inner } => {
                    let slot = *index;
                    let start = pos;
                    self.run(inner, pos, &mut |m: &mut Matcher<'t>, p: usize| {
                        let before = m.caps[slot];
                        m.caps[slot] = Some((start, p));
                        if k(m, p) {
                            return true;
                        }
                        m.caps[slot] = before;
                        false
                    })
                }
                Node::Repeat { node: inner, rep } => {
                    if matches!(**inner, Node::Char(_) | Node::Any | Node::Class { .. }) {
                        self.repeat_single(inner, *rep, pos, k)
                    } else {
                        self.repeat(inner, *rep, 0, pos, k)
                    }
                }
            }
        }

        fn seq(&mut self, items: &[Node], i: usize, pos: usize, k: Cont<'_, 't>) -> bool {
            if i == items.len() {
                return k(self, pos);
            }
            let mut next = |m: &mut Matcher<'t>, p: usize| m.seq(items, i + 1, p, &mut *k);
            self.run(&items[i], pos, &mut next)
        }

        /// Repetition of a one-character node: no recursion per character.
        fn repeat_single(&mut self, node: &Node, rep: Rep, pos: usize, k: Cont<'_, 't>) -> bool {
            let limit = rep.max.map_or(usize::MAX, |m| m as usize);
            let mut n = 0usize;
            while n < limit && pos + n < self.text.len() && self.single(node, self.text[pos + n]) {
                n += 1;
                self.steps += 1;
                if self.steps > STEP_LIMIT {
                    self.exhausted = true;
                    return false;
                }
            }
            let min = rep.min as usize;
            if n < min {
                return false;
            }
            if rep.greedy {
                for i in (min..=n).rev() {
                    if k(self, pos + i) {
                        return true;
                    }
                }
            } else {
                for i in min..=n {
                    if k(self, pos + i) {
                        return true;
                    }
                }
            }
            false
        }

        fn repeat(
            &mut self,
            node: &Node,
            rep: Rep,
            count: u32,
            pos: usize,
            k: Cont<'_, 't>,
        ) -> bool {
            let more = rep.max.is_none_or(|m| count < m);
            if rep.greedy {
                if more && self.one_more(node, rep, count, pos, k) {
                    return true;
                }
                count >= rep.min && k(self, pos)
            } else {
                if count >= rep.min && k(self, pos) {
                    return true;
                }
                more && self.one_more(node, rep, count, pos, k)
            }
        }

        fn one_more(
            &mut self,
            node: &Node,
            rep: Rep,
            count: u32,
            pos: usize,
            k: Cont<'_, 't>,
        ) -> bool {
            let mut next = |m: &mut Matcher<'t>, p: usize| {
                // An iteration that consumed nothing cannot make progress.
                if p == pos && count >= rep.min {
                    return false;
                }
                m.repeat(node, rep, count + 1, p, &mut *k)
            };
            self.run(node, pos, &mut next)
        }

        fn single(&self, node: &Node, c: char) -> bool {
            match node {
                Node::Char(x) => self.same_char(c, *x),
                Node::Any => self.dotall || (c != '\n' && c != '\r'),
                Node::Class { items, negated } => {
                    let direct = items.iter().any(|item| item_hit(*item, c));
                    let folded = self.icase && {
                        let low = lower(c);
                        let up = c.to_uppercase().next().unwrap_or(c);
                        items
                            .iter()
                            .any(|item| item_hit(*item, low) || item_hit(*item, up))
                    };
                    (direct || folded) != *negated
                }
                _ => false,
            }
        }

        fn same_char(&self, a: char, b: char) -> bool {
            a == b || (self.icase && lower(a) == lower(b))
        }
    }
}
/// JSON Query (jsonquery.org): lexer, parser and evaluator.
///
/// Missing properties evaluate to `null`. `exists(.path)` tells them apart.
/// Functions that take a per-item argument (`filter`, `map`, `sort`, `pick`, ...)
/// evaluate it once per array item; every other argument is evaluated against
/// the current value.
mod jsonquery {
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    enum Tok {
        Num(String),
        Str(String),
        Ident(String),
        Dot,
        LBracket,
        RBracket,
        LParen,
        RParen,
        LBrace,
        RBrace,
        Comma,
        Colon,
        Pipe,
        Plus,
        Minus,
        Star,
        Slash,
        Percent,
        Caret,
        Eq,
        Ne,
        Lt,
        Le,
        Gt,
        Ge,
        Eof,
    }

    #[derive(Debug, Clone)]
    enum Seg {
        Key(String),
        Index(i64),
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum BinOp {
        Add,
        Sub,
        Mul,
        Div,
        Mod,
        Pow,
        Eq,
        Ne,
        Lt,
        Le,
        Gt,
        Ge,
        In,
        NotIn,
        And,
        Or,
    }

    #[derive(Debug, Clone)]
    enum Node {
        Lit(Value),
        Path(Vec<Seg>),
        Pipe(Box<Node>, Box<Node>),
        Bin(BinOp, Box<Node>, Box<Node>),
        Neg(Box<Node>),
        Call(String, Vec<Node>),
        Array(Vec<Node>),
        Object(Vec<(String, Node)>),
    }

    fn skip_digits(chars: &[char], i: &mut usize) {
        while chars.get(*i).is_some_and(|c| c.is_ascii_digit()) {
            *i += 1;
        }
    }

    fn lex(src: &str) -> Result<Vec<(Tok, usize)>, String> {
        let chars: Vec<char> = src.chars().collect();
        let mut out: Vec<(Tok, usize)> = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c.is_whitespace() {
                i += 1;
                continue;
            }
            if out.len() >= MAX_TOKENS {
                return Err(too_long());
            }
            let start = i;
            let tok = match c {
                '0'..='9' => {
                    let begin = i;
                    skip_digits(&chars, &mut i);
                    if chars.get(i).copied() == Some('.')
                        && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit())
                    {
                        i += 1;
                        skip_digits(&chars, &mut i);
                    }
                    if let Some('e' | 'E') = chars.get(i).copied() {
                        let mut j = i + 1;
                        if let Some('+' | '-') = chars.get(j).copied() {
                            j += 1;
                        }
                        if chars.get(j).is_some_and(|d| d.is_ascii_digit()) {
                            i = j;
                            skip_digits(&chars, &mut i);
                        }
                    }
                    Tok::Num(chars[begin..i].iter().collect())
                }
                '"' => {
                    let (text, next) =
                        read_json_string(&chars, i).map_err(|e| syntax(start, &e))?;
                    i = next;
                    Tok::Str(text)
                }
                c if c.is_alphabetic() || c == '_' || c == '$' => {
                    let begin = i;
                    while chars
                        .get(i)
                        .is_some_and(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    {
                        i += 1;
                    }
                    Tok::Ident(chars[begin..i].iter().collect())
                }
                _ => {
                    let two = match (c, chars.get(i + 1).copied()) {
                        ('=', Some('=')) => Some(Tok::Eq),
                        ('!', Some('=')) => Some(Tok::Ne),
                        ('<', Some('=')) => Some(Tok::Le),
                        ('>', Some('=')) => Some(Tok::Ge),
                        _ => None,
                    };
                    match two {
                        Some(tok) => {
                            i += 2;
                            tok
                        }
                        None => {
                            i += 1;
                            match c {
                                '.' => Tok::Dot,
                                '[' => Tok::LBracket,
                                ']' => Tok::RBracket,
                                '(' => Tok::LParen,
                                ')' => Tok::RParen,
                                '{' => Tok::LBrace,
                                '}' => Tok::RBrace,
                                ',' => Tok::Comma,
                                ':' => Tok::Colon,
                                '|' => Tok::Pipe,
                                '+' => Tok::Plus,
                                '-' => Tok::Minus,
                                '*' => Tok::Star,
                                '/' => Tok::Slash,
                                '%' => Tok::Percent,
                                '^' => Tok::Caret,
                                '<' => Tok::Lt,
                                '>' => Tok::Gt,
                                other => {
                                    return Err(syntax(
                                        start,
                                        &format!("Unexpected character '{other}'"),
                                    ))
                                }
                            }
                        }
                    }
                }
            };
            out.push((tok, start));
        }
        out.push((Tok::Eof, chars.len()));
        Ok(out)
    }

    fn describe(tok: &Tok) -> String {
        match tok {
            Tok::Eof => "the end of the query".to_string(),
            Tok::Num(text) => format!("'{text}'"),
            Tok::Ident(name) => format!("'{name}'"),
            Tok::Str(_) => "a string".to_string(),
            other => format!("'{}'", symbol(other)),
        }
    }

    fn symbol(tok: &Tok) -> &'static str {
        match tok {
            Tok::Dot => ".",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::Comma => ",",
            Tok::Colon => ":",
            Tok::Pipe => "|",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Star => "*",
            Tok::Slash => "/",
            Tok::Percent => "%",
            Tok::Caret => "^",
            Tok::Eq => "==",
            Tok::Ne => "!=",
            Tok::Lt => "<",
            Tok::Le => "<=",
            Tok::Gt => ">",
            Tok::Ge => ">=",
            _ => "?",
        }
    }

    struct Parser {
        toks: Vec<(Tok, usize)>,
        pos: usize,
        depth: usize,
    }

    impl Parser {
        fn index(&self) -> usize {
            self.pos.min(self.toks.len() - 1)
        }

        fn peek(&self) -> &Tok {
            &self.toks[self.index()].0
        }

        fn peek_at(&self, n: usize) -> &Tok {
            &self.toks[(self.pos + n).min(self.toks.len() - 1)].0
        }

        fn here(&self) -> usize {
            self.toks[self.index()].1
        }

        fn advance(&mut self) {
            if self.pos < self.toks.len() - 1 {
                self.pos += 1;
            }
        }

        fn fail<T>(&self, message: &str) -> Result<T, String> {
            Err(syntax(self.here(), message))
        }

        fn expect(&mut self, tok: &Tok, what: &str) -> Result<(), String> {
            if self.peek() == tok {
                self.advance();
                Ok(())
            } else {
                self.fail(&format!("expected {what}"))
            }
        }

        fn nested<T>(
            &mut self,
            parse: impl FnOnce(&mut Self) -> Result<T, String>,
        ) -> Result<T, String> {
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return Err(too_deep());
            }
            let result = parse(self);
            self.depth -= 1;
            result
        }

        /// `a | b`: the right side runs on the left side's result.
        fn pipe(&mut self) -> Result<Node, String> {
            let mut left = self.binary(0)?;
            while *self.peek() == Tok::Pipe {
                self.advance();
                let right = self.binary(0)?;
                left = Node::Pipe(Box::new(left), Box::new(right));
            }
            Ok(left)
        }

        /// Precedence climbing over the binary operators; `min` is the lowest level
        /// accepted. Levels: 0 `or`, 1 `and`, 2 comparisons and `in`, 3 `+ -`,
        /// 4 `* / %`. One frame handles every level, which keeps deep nesting
        /// within the stack.
        fn binary(&mut self, min: u8) -> Result<Node, String> {
            let mut left = self.power()?;
            while let Some((op, level, width)) = self.operator() {
                if level < min {
                    break;
                }
                for _ in 0..width {
                    self.advance();
                }
                let right = self.binary(level + 1)?;
                left = Node::Bin(op, Box::new(left), Box::new(right));
            }
            Ok(left)
        }

        /// `a ^ b`: right-associative, binds tighter than the other operators.
        fn power(&mut self) -> Result<Node, String> {
            let base = self.unary()?;
            if *self.peek() == Tok::Caret {
                self.advance();
                let exponent = self.nested(|p| p.power())?;
                return Ok(Node::Bin(BinOp::Pow, Box::new(base), Box::new(exponent)));
            }
            Ok(base)
        }

        /// The binary operator at the current token: (operator, level, tokens used).
        fn operator(&self) -> Option<(BinOp, u8, usize)> {
            let tok = self.peek();
            match tok {
                Tok::Ident(s) if s.as_str() == "or" => Some((BinOp::Or, 0, 1)),
                Tok::Ident(s) if s.as_str() == "and" => Some((BinOp::And, 1, 1)),
                Tok::Eq => Some((BinOp::Eq, 2, 1)),
                Tok::Ne => Some((BinOp::Ne, 2, 1)),
                Tok::Lt => Some((BinOp::Lt, 2, 1)),
                Tok::Le => Some((BinOp::Le, 2, 1)),
                Tok::Gt => Some((BinOp::Gt, 2, 1)),
                Tok::Ge => Some((BinOp::Ge, 2, 1)),
                Tok::Ident(s) if s.as_str() == "in" => Some((BinOp::In, 2, 1)),
                Tok::Ident(s)
                    if s.as_str() == "not"
                        && matches!(self.peek_at(1), Tok::Ident(n) if n.as_str() == "in") =>
                {
                    Some((BinOp::NotIn, 2, 2))
                }
                Tok::Plus => Some((BinOp::Add, 3, 1)),
                Tok::Minus => Some((BinOp::Sub, 3, 1)),
                Tok::Star => Some((BinOp::Mul, 4, 1)),
                Tok::Slash => Some((BinOp::Div, 4, 1)),
                Tok::Percent => Some((BinOp::Mod, 4, 1)),
                _ => None,
            }
        }

        fn unary(&mut self) -> Result<Node, String> {
            if *self.peek() == Tok::Minus {
                self.advance();
                let inner = self.nested(|p| p.unary())?;
                return Ok(Node::Neg(Box::new(inner)));
            }
            self.primary()
        }

        fn primary(&mut self) -> Result<Node, String> {
            let at = self.here();
            let tok = self.peek().clone();
            match tok {
                Tok::Num(text) => {
                    self.advance();
                    Ok(Node::Lit(number_literal(&text)))
                }
                Tok::Str(text) => {
                    self.advance();
                    Ok(Node::Lit(Value::String(text)))
                }
                Tok::Dot => {
                    self.advance();
                    Ok(Node::Path(self.path_after_dot()?))
                }
                Tok::LParen => {
                    self.advance();
                    let inner = self.nested(|p| p.pipe())?;
                    self.expect(&Tok::RParen, "')'")?;
                    Ok(inner)
                }
                Tok::LBracket => {
                    self.advance();
                    Ok(Node::Array(self.list(&Tok::RBracket)?))
                }
                Tok::LBrace => self.object_literal(),
                Tok::Ident(name) => self.named(name, at),
                other => Err(syntax(
                    at,
                    &format!("Expected a value, found {}", describe(&other)),
                )),
            }
        }

        /// A function call (`name(...)`) or one of the keywords `true`, `false`, `null`.
        fn named(&mut self, name: String, at: usize) -> Result<Node, String> {
            self.advance();
            if *self.peek() == Tok::LParen {
                self.advance();
                let args = self.list(&Tok::RParen)?;
                return Ok(Node::Call(name, args));
            }
            match name.as_str() {
                "true" => Ok(Node::Lit(Value::Bool(true))),
                "false" => Ok(Node::Lit(Value::Bool(false))),
                "null" => Ok(Node::Lit(Value::Null)),
                _ => Err(syntax(
                    at,
                    &format!("Unknown name '{name}'. Properties start with a dot, like .{name}"),
                )),
            }
        }

        /// Comma-separated expressions up to `close`; the opening token is consumed.
        fn list(&mut self, close: &Tok) -> Result<Vec<Node>, String> {
            let mut items = Vec::new();
            if self.peek() == close {
                self.advance();
                return Ok(items);
            }
            loop {
                items.push(self.nested(|p| p.pipe())?);
                if *self.peek() == Tok::Comma {
                    self.advance();
                    continue;
                }
                self.expect(close, "',' or the closing bracket")?;
                return Ok(items);
            }
        }

        fn object_literal(&mut self) -> Result<Node, String> {
            self.advance();
            let mut entries = Vec::new();
            if *self.peek() == Tok::RBrace {
                self.advance();
                return Ok(Node::Object(entries));
            }
            loop {
                let key = match self.peek().clone() {
                    Tok::Str(s) | Tok::Ident(s) => {
                        self.advance();
                        s
                    }
                    _ => return self.fail("expected a key"),
                };
                self.expect(&Tok::Colon, "':'")?;
                let value = self.nested(|p| p.pipe())?;
                entries.push((key, value));
                if *self.peek() == Tok::Comma {
                    self.advance();
                    continue;
                }
                self.expect(&Tok::RBrace, "'}'")?;
                return Ok(Node::Object(entries));
            }
        }

        /// Segments after a leading dot (the dot is already consumed).
        fn path_after_dot(&mut self) -> Result<Vec<Seg>, String> {
            let mut segs = Vec::new();
            match self.peek().clone() {
                Tok::Ident(name) => {
                    self.advance();
                    segs.push(Seg::Key(name));
                }
                Tok::LBracket => segs.push(self.bracket_seg()?),
                _ => {}
            }
            self.path_tail(&mut segs)?;
            Ok(segs)
        }

        /// Further `.name`, `.[...]` and `[...]` segments.
        fn path_tail(&mut self, segs: &mut Vec<Seg>) -> Result<(), String> {
            loop {
                if *self.peek() == Tok::Dot
                    && matches!(self.peek_at(1), Tok::Ident(_) | Tok::LBracket)
                {
                    self.advance();
                    match self.peek().clone() {
                        Tok::Ident(name) => {
                            self.advance();
                            segs.push(Seg::Key(name));
                        }
                        _ => segs.push(self.bracket_seg()?),
                    }
                } else if *self.peek() == Tok::LBracket {
                    segs.push(self.bracket_seg()?);
                } else {
                    return Ok(());
                }
            }
        }

        fn bracket_seg(&mut self) -> Result<Seg, String> {
            self.expect(&Tok::LBracket, "'['")?;
            let seg = match self.peek().clone() {
                Tok::Str(s) => {
                    self.advance();
                    Seg::Key(s)
                }
                Tok::Num(_) | Tok::Minus => {
                    let negative = *self.peek() == Tok::Minus;
                    if negative {
                        self.advance();
                    }
                    let Tok::Num(text) = self.peek().clone() else {
                        return self.fail("expected an index");
                    };
                    self.advance();
                    let n: i64 = match text.parse() {
                        Ok(n) => n,
                        Err(_) => return self.fail("expected a whole-number index"),
                    };
                    Seg::Index(if negative { -n } else { n })
                }
                _ => return self.fail("expected a quoted property name or an index"),
            };
            self.expect(&Tok::RBracket, "']'")?;
            Ok(seg)
        }
    }

    fn number_literal(text: &str) -> Value {
        match parse(text) {
            Ok(value @ Value::Number(_)) => value,
            _ => Value::Number(number_text(text.parse::<f64>().unwrap_or(0.0))),
        }
    }

    fn parse_query(src: &str) -> Result<Node, String> {
        let toks = lex(src)?;
        let mut parser = Parser {
            toks,
            pos: 0,
            depth: 0,
        };
        let node = parser.pipe()?;
        if *parser.peek() != Tok::Eof {
            let found = describe(parser.peek());
            return parser.fail(&format!("Unexpected {found}"));
        }
        Ok(node)
    }

    /// Follows `segs` from `value`. `None` when a step is missing.
    fn walk<'a>(value: &'a Value, segs: &[Seg]) -> Option<&'a Value> {
        let mut cur = value;
        for seg in segs {
            cur = match (seg, cur) {
                (Seg::Key(key), Value::Object(_)) => cur.member(key)?,
                (Seg::Index(i), Value::Array(items)) => items.get(index_in(*i, items.len())?)?,
                _ => return None,
            };
        }
        Some(cur)
    }

    fn truthy(value: &Value) -> bool {
        match value {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(_) => number_of(value).is_some_and(|f| f != 0.0),
            Value::String(_) | Value::Array(_) | Value::Object(_) => true,
        }
    }

    fn need_number(value: &Value, op: &str) -> Result<f64, String> {
        number_of(value).ok_or_else(|| format!("'{op}' needs numbers"))
    }

    fn string_arg(value: Value, name: &str) -> Result<String, String> {
        match value {
            Value::String(s) => Ok(s),
            _ => Err(format!("{name} needs text")),
        }
    }

    fn key_string(value: &Value) -> String {
        match value {
            Value::String(s) => s.clone(),
            other => other.to_compact(),
        }
    }

    fn items_of<'a>(name: &str, value: &'a Value) -> Result<&'a [Value], String> {
        match value {
            Value::Array(items) => Ok(items),
            _ => Err(format!("{name} needs a list")),
        }
    }

    fn arg<'a>(name: &str, args: &'a [Node], i: usize) -> Result<&'a Node, String> {
        args.get(i)
            .ok_or_else(|| format!("{name} needs more arguments"))
    }

    /// The value a per-item argument yields for one item: the item itself when
    /// there is no argument.
    fn key_of(args: &[Node], item: &Value) -> Result<Value, String> {
        match args.first() {
            Some(node) => eval(node, item),
            None => Ok(item.clone()),
        }
    }

    fn keyed_values(name: &str, args: &[Node], cur: &Value) -> Result<Vec<Value>, String> {
        items_of(name, cur)?
            .iter()
            .map(|item| key_of(args, item))
            .collect()
    }

    /// `sort(key, "desc")`, `sort("desc")`, `sort(key)` or `sort()`.
    fn sort_args(args: &[Node]) -> (&[Node], Option<&Node>) {
        let none: &[Node] = &[];
        match args {
            [] => (none, None),
            [only] if is_direction(only) => (none, Some(only)),
            [key] => (std::slice::from_ref(key), None),
            [key, dir, ..] => (std::slice::from_ref(key), Some(dir)),
        }
    }

    fn is_direction(node: &Node) -> bool {
        matches!(node, Node::Lit(Value::String(s)) if s == "asc" || s == "desc")
    }

    fn clamp_index(f: f64, len: usize) -> usize {
        if f.is_nan() || f <= 0.0 {
            0
        } else {
            (f as usize).min(len)
        }
    }

    fn contains(needle: &Value, haystack: &Value) -> Result<bool, String> {
        match (haystack, needle) {
            (Value::Array(items), _) => Ok(items.iter().any(|item| json_equal(item, needle))),
            (Value::String(text), Value::String(part)) => Ok(text.contains(part.as_str())),
            (Value::Object(entries), Value::String(key)) => {
                Ok(entries.iter().any(|(k, _)| k == key))
            }
            _ => Err("'in' needs a list, text or object on the right".to_string()),
        }
    }

    fn arithmetic(op: BinOp, l: &Value, r: &Value) -> Result<Value, String> {
        let symbol = match op {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            _ => "^",
        };
        let a = need_number(l, symbol)?;
        let b = need_number(r, symbol)?;
        let result = match op {
            BinOp::Add => a + b,
            BinOp::Sub => a - b,
            BinOp::Mul => a * b,
            BinOp::Div | BinOp::Mod if b == 0.0 => return Err("Division by zero".to_string()),
            BinOp::Div => a / b,
            BinOp::Mod => a % b,
            _ => a.powf(b),
        };
        number_value(result)
    }

    /// Applies a binary operator to two evaluated values.
    fn apply(op: BinOp, l: &Value, r: &Value) -> Result<Value, String> {
        Ok(match op {
            BinOp::Add => match (l, r) {
                (Value::String(_), _) | (_, Value::String(_)) => {
                    Value::String(format!("{}{}", key_string(l), key_string(r)))
                }
                (Value::Array(a), Value::Array(b)) => {
                    Value::Array(a.iter().chain(b).cloned().collect())
                }
                _ => arithmetic(op, l, r)?,
            },
            BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod | BinOp::Pow => arithmetic(op, l, r)?,
            BinOp::Eq => Value::Bool(json_equal(l, r)),
            BinOp::Ne => Value::Bool(!json_equal(l, r)),
            BinOp::Lt => Value::Bool(ordered(l, r) == Some(Ordering::Less)),
            BinOp::Le => Value::Bool(matches!(
                ordered(l, r),
                Some(Ordering::Less | Ordering::Equal)
            )),
            BinOp::Gt => Value::Bool(ordered(l, r) == Some(Ordering::Greater)),
            BinOp::Ge => Value::Bool(matches!(
                ordered(l, r),
                Some(Ordering::Greater | Ordering::Equal)
            )),
            BinOp::In => Value::Bool(contains(l, r)?),
            BinOp::NotIn => Value::Bool(!contains(l, r)?),
            BinOp::And => Value::Bool(truthy(l) && truthy(r)),
            BinOp::Or => Value::Bool(truthy(l) || truthy(r)),
        })
    }

    fn binary_op(op: BinOp, left: &Node, right: &Node, cur: &Value) -> Result<Value, String> {
        match op {
            BinOp::And => {
                if !truthy(&eval(left, cur)?) {
                    return Ok(Value::Bool(false));
                }
                Ok(Value::Bool(truthy(&eval(right, cur)?)))
            }
            BinOp::Or => {
                if truthy(&eval(left, cur)?) {
                    return Ok(Value::Bool(true));
                }
                Ok(Value::Bool(truthy(&eval(right, cur)?)))
            }
            _ => {
                let l = eval(left, cur)?;
                let r = eval(right, cur)?;
                apply(op, &l, &r)
            }
        }
    }

    fn eval(node: &Node, cur: &Value) -> Result<Value, String> {
        match node {
            Node::Lit(value) => Ok(value.clone()),
            Node::Path(segs) => Ok(walk(cur, segs).cloned().unwrap_or(Value::Null)),
            Node::Pipe(left, right) => {
                let value = eval(left, cur)?;
                eval(right, &value)
            }
            Node::Neg(inner) => {
                let value = eval(inner, cur)?;
                number_value(-need_number(&value, "-")?)
            }
            Node::Bin(op, left, right) => binary_op(*op, left, right, cur),
            Node::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(eval(item, cur)?);
                }
                Ok(Value::Array(out))
            }
            Node::Object(entries) => {
                let mut out = Vec::with_capacity(entries.len());
                for (key, value) in entries {
                    out.push((key.clone(), eval(value, cur)?));
                }
                Ok(Value::Object(out))
            }
            Node::Call(name, args) => call(name, args, cur),
        }
    }

    fn sort_items(name: &str, args: &[Node], cur: &Value) -> Result<Value, String> {
        let (key_args, direction) = sort_args(args);
        let desc = match direction {
            None => false,
            Some(node) => match eval(node, cur)? {
                Value::String(s) if s == "asc" => false,
                Value::String(s) if s == "desc" => true,
                _ => return Err("sort direction must be \"asc\" or \"desc\"".to_string()),
            },
        };
        let mut keyed = Vec::new();
        for item in items_of(name, cur)? {
            keyed.push((key_of(key_args, item)?, item.clone()));
        }
        keyed.sort_by(|a, b| {
            if desc {
                compare_values(&b.0, &a.0)
            } else {
                compare_values(&a.0, &b.0)
            }
        });
        Ok(Value::Array(
            keyed.into_iter().map(|(_, item)| item).collect(),
        ))
    }

    /// Groups the items by key, in first-seen key order.
    fn group_items(
        name: &str,
        args: &[Node],
        cur: &Value,
        one_per_key: bool,
    ) -> Result<Value, String> {
        let mut out: Vec<(String, Value)> = Vec::new();
        for item in items_of(name, cur)? {
            let key = key_string(&key_of(args, item)?);
            match out.iter().position(|(k, _)| *k == key) {
                Some(_) if one_per_key => {}
                Some(i) => {
                    if let Value::Array(group) = &mut out[i].1 {
                        group.push(item.clone());
                    }
                }
                None if one_per_key => out.push((key, item.clone())),
                None => out.push((key, Value::Array(vec![item.clone()]))),
            }
        }
        Ok(Value::Object(out))
    }

    fn unique_by(name: &str, args: &[Node], cur: &Value) -> Result<Value, String> {
        let mut keys: Vec<Value> = Vec::new();
        let mut out = Vec::new();
        for item in items_of(name, cur)? {
            let key = key_of(args, item)?;
            if !keys.iter().any(|k| json_equal(k, &key)) {
                keys.push(key);
                out.push(item.clone());
            }
        }
        Ok(Value::Array(out))
    }

    fn pick(args: &[Node], cur: &Value) -> Result<Value, String> {
        let mut paths: Vec<Vec<Seg>> = Vec::new();
        for node in args {
            match node {
                Node::Path(segs) => paths.push(segs.clone()),
                _ => return Err("pick needs property paths such as .name".to_string()),
            }
        }
        let texts: Vec<Vec<String>> = paths
            .iter()
            .map(|segs| {
                segs.iter()
                    .map(|seg| match seg {
                        Seg::Key(key) => key.clone(),
                        Seg::Index(i) => i.to_string(),
                    })
                    .collect()
            })
            .collect();
        let names = pick_key_names(&texts);
        let one = |item: &Value| -> Value {
            if !matches!(item, Value::Object(_)) {
                return Value::Null;
            }
            let entries = paths
                .iter()
                .zip(names.iter())
                .filter_map(|(segs, name)| walk(item, segs).map(|v| (name.clone(), v.clone())))
                .collect();
            Value::Object(entries)
        };
        match cur {
            Value::Array(items) => Ok(Value::Array(items.iter().map(one).collect())),
            Value::Object(_) => Ok(one(cur)),
            _ => Err("pick needs an object or a list of objects".to_string()),
        }
    }

    /// Ordering of two values of the same comparable kind; `None` otherwise.
    fn ordered(l: &Value, r: &Value) -> Option<Ordering> {
        match (l, r) {
            (Value::Number(_), Value::Number(_))
            | (Value::String(_), Value::String(_))
            | (Value::Bool(_), Value::Bool(_)) => Some(compare_values(l, r)),
            _ => None,
        }
    }

    /// A number from text such as `" 2.5 "` or `"1e4"`; `null` when it is not one.
    fn number_from_text(text: &str) -> Value {
        let t = text.trim();
        let plain = t
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
        match t.parse::<f64>() {
            Ok(f) if plain && f.is_finite() => number_value(f).unwrap_or(Value::Null),
            _ => Value::Null,
        }
    }

    /// `(compiled pattern, text)` for `name(text, pattern, flags?)`.
    fn regex_input(
        name: &str,
        args: &[Node],
        cur: &Value,
    ) -> Result<(regex::Regex, String), String> {
        let text = string_arg(eval(arg(name, args, 0)?, cur)?, name)?;
        let pattern = string_arg(eval(arg(name, args, 1)?, cur)?, name)?;
        let flags = match args.get(2) {
            Some(node) => string_arg(eval(node, cur)?, name)?,
            None => String::new(),
        };
        Ok((regex::compile(&pattern, &flags)?, text))
    }

    /// `{value, groups?, namedGroups?}` for one match.
    fn match_value(re: &regex::Regex, chars: &[char], m: &regex::Match) -> Value {
        let text_of = |s: usize, e: usize| Value::String(chars[s..e].iter().collect());
        let mut fields = vec![("value".to_string(), text_of(m.start, m.end))];
        if re.group_count() > 0 {
            let groups = m
                .groups
                .iter()
                .map(|g| g.map_or(Value::Null, |(s, e)| text_of(s, e)))
                .collect();
            fields.push(("groups".to_string(), Value::Array(groups)));
        }
        if !re.names().is_empty() {
            let named = re
                .names()
                .iter()
                .map(|(name, index)| {
                    let slot = m.groups.get(index - 1).copied().flatten();
                    (
                        name.clone(),
                        slot.map_or(Value::Null, |(s, e)| text_of(s, e)),
                    )
                })
                .collect();
            fields.push(("namedGroups".to_string(), Value::Object(named)));
        }
        Value::Object(fields)
    }

    /// `mapObject(callback)`: the callback sees `{key, value}` for each entry and
    /// returns `{key, value}` for the new entry.
    fn map_object(args: &[Node], cur: &Value) -> Result<Value, String> {
        let f = arg("mapObject", args, 0)?;
        let Value::Object(entries) = cur else {
            return Err("mapObject needs an object".to_string());
        };
        let mut out = Vec::with_capacity(entries.len());
        for (key, value) in entries {
            let pair = Value::Object(vec![
                ("key".to_string(), Value::String(key.clone())),
                ("value".to_string(), value.clone()),
            ]);
            let Value::Object(fields) = eval(f, &pair)? else {
                return Err("mapObject callback must return an object".to_string());
            };
            let field = |want: &str| {
                fields
                    .iter()
                    .find(|(k, _)| k.as_str() == want)
                    .map(|(_, v)| v.clone())
            };
            let new_key = string_arg(field("key").unwrap_or(Value::Null), "mapObject")?;
            out.push((new_key, field("value").unwrap_or(Value::Null)));
        }
        Ok(Value::Object(out))
    }

    fn call(name: &str, args: &[Node], cur: &Value) -> Result<Value, String> {
        match name {
            "filter" => {
                let pred = arg(name, args, 0)?;
                let mut out = Vec::new();
                for item in items_of(name, cur)? {
                    if truthy(&eval(pred, item)?) {
                        out.push(item.clone());
                    }
                }
                Ok(Value::Array(out))
            }
            "map" | "mapValues" => {
                let f = arg(name, args, 0)?;
                match cur {
                    Value::Array(items) => Ok(Value::Array(
                        items
                            .iter()
                            .map(|item| eval(f, item))
                            .collect::<Result<Vec<Value>, String>>()?,
                    )),
                    Value::Object(entries) => {
                        let mut out = Vec::with_capacity(entries.len());
                        for (key, value) in entries {
                            out.push((key.clone(), eval(f, value)?));
                        }
                        Ok(Value::Object(out))
                    }
                    _ => Err(format!("{name} needs a list or an object")),
                }
            }
            "mapObject" => map_object(args, cur),
            "mapKeys" => {
                let f = arg(name, args, 0)?;
                let Value::Object(entries) = cur else {
                    return Err("mapKeys needs an object".to_string());
                };
                let mut out = Vec::with_capacity(entries.len());
                for (key, value) in entries {
                    let new_key = string_arg(eval(f, &Value::String(key.clone()))?, "mapKeys")?;
                    out.push((new_key, value.clone()));
                }
                Ok(Value::Object(out))
            }
            "sort" => sort_items(name, args, cur),
            "groupBy" => group_items(name, args, cur, false),
            "keyBy" => group_items(name, args, cur, true),
            "uniq" => {
                let mut out: Vec<Value> = Vec::new();
                for item in items_of(name, cur)? {
                    if !out.iter().any(|o| json_equal(o, item)) {
                        out.push(item.clone());
                    }
                }
                Ok(Value::Array(out))
            }
            "uniqBy" => unique_by(name, args, cur),
            "flatten" => {
                let mut out = Vec::new();
                for item in items_of(name, cur)? {
                    match item {
                        Value::Array(inner) => out.extend(inner.iter().cloned()),
                        other => out.push(other.clone()),
                    }
                }
                Ok(Value::Array(out))
            }
            "reverse" => match cur {
                Value::Array(items) => Ok(Value::Array(items.iter().rev().cloned().collect())),
                Value::String(text) => Ok(Value::String(text.chars().rev().collect())),
                _ => Err("reverse needs a list or text".to_string()),
            },
            "limit" => {
                let n = need_number(&eval(arg(name, args, 0)?, cur)?, name)?;
                let take = if n <= 0.0 { 0 } else { n as usize };
                Ok(Value::Array(
                    items_of(name, cur)?.iter().take(take).cloned().collect(),
                ))
            }
            "sum" | "prod" | "average" => {
                if !matches!(cur, Value::Array(_)) {
                    return Ok(Value::Null);
                }
                let nums = keyed_values(name, args, cur)?
                    .iter()
                    .map(|v| need_number(v, name))
                    .collect::<Result<Vec<f64>, String>>()?;
                match name {
                    "sum" => number_value(nums.iter().sum()),
                    _ if nums.is_empty() => Ok(Value::Null),
                    "prod" => number_value(nums.iter().product()),
                    _ => number_value(nums.iter().sum::<f64>() / nums.len() as f64),
                }
            }
            "min" | "max" => {
                if !matches!(cur, Value::Array(_)) {
                    return Ok(Value::Null);
                }
                let values = keyed_values(name, args, cur)?;
                let is_max = name == "max";
                let best = values.iter().reduce(|best, v| {
                    let order = compare_values(v, best);
                    if (is_max && order == Ordering::Greater)
                        || (!is_max && order == Ordering::Less)
                    {
                        v
                    } else {
                        best
                    }
                });
                Ok(best.cloned().unwrap_or(Value::Null))
            }
            "size" => match cur {
                Value::Array(items) => Ok(Value::Number(items.len().to_string())),
                Value::Object(entries) => Ok(Value::Number(entries.len().to_string())),
                Value::String(text) => Ok(Value::Number(text.chars().count().to_string())),
                _ => Err("size needs a list, an object or text".to_string()),
            },
            "keys" => match cur {
                Value::Object(entries) => Ok(Value::Array(
                    entries
                        .iter()
                        .map(|(k, _)| Value::String(k.clone()))
                        .collect(),
                )),
                Value::Array(items) => Ok(Value::Array(
                    (0..items.len())
                        .map(|i| Value::Number(i.to_string()))
                        .collect(),
                )),
                _ => Err("keys needs a list or an object".to_string()),
            },
            "values" => match cur {
                Value::Object(entries) => Ok(Value::Array(
                    entries.iter().map(|(_, v)| v.clone()).collect(),
                )),
                Value::Array(items) => Ok(Value::Array(items.clone())),
                _ => Err("values needs a list or an object".to_string()),
            },
            "join" => {
                let sep = match args.first() {
                    Some(node) => string_arg(eval(node, cur)?, name)?,
                    None => String::new(),
                };
                let parts: Vec<String> = items_of(name, cur)?.iter().map(key_string).collect();
                Ok(Value::String(parts.join(&sep)))
            }
            "split" => {
                let text = string_arg(eval(arg(name, args, 0)?, cur)?, name)?;
                let parts: Vec<Value> = match args.get(1) {
                    None => text
                        .split_whitespace()
                        .map(|p| Value::String(p.to_string()))
                        .collect(),
                    Some(node) => {
                        let sep = string_arg(eval(node, cur)?, name)?;
                        if sep.is_empty() {
                            text.chars().map(|c| Value::String(c.to_string())).collect()
                        } else {
                            text.split(sep.as_str())
                                .map(|p| Value::String(p.to_string()))
                                .collect()
                        }
                    }
                };
                Ok(Value::Array(parts))
            }
            "substring" => {
                let text = string_arg(eval(arg(name, args, 0)?, cur)?, name)?;
                let chars: Vec<char> = text.chars().collect();
                let len = chars.len();
                let start = clamp_index(need_number(&eval(arg(name, args, 1)?, cur)?, name)?, len);
                let end = match args.get(2) {
                    Some(node) => clamp_index(need_number(&eval(node, cur)?, name)?, len),
                    None => len,
                };
                let (from, to) = if start <= end {
                    (start, end)
                } else {
                    (end, end)
                };
                Ok(Value::String(
                    chars.get(from..to).unwrap_or(&[]).iter().collect(),
                ))
            }
            "object" => {
                if args.len() % 2 == 1 {
                    return Err("object needs key and value pairs".to_string());
                }
                let mut entries = Vec::new();
                for pair in args.chunks(2) {
                    let [key_node, value_node] = pair else {
                        return Err("object needs key and value pairs".to_string());
                    };
                    let key = string_arg(eval(key_node, cur)?, name)?;
                    entries.push((key, eval(value_node, cur)?));
                }
                Ok(Value::Object(entries))
            }
            "array" => {
                let mut out = Vec::with_capacity(args.len());
                for node in args {
                    out.push(eval(node, cur)?);
                }
                Ok(Value::Array(out))
            }
            "pick" => pick(args, cur),
            "exists" => {
                let present = match arg(name, args, 0)? {
                    Node::Path(segs) => walk(cur, segs).is_some(),
                    other => !matches!(eval(other, cur)?, Value::Null),
                };
                Ok(Value::Bool(present))
            }
            "not" => Ok(Value::Bool(!truthy(&eval(arg(name, args, 0)?, cur)?))),
            "and" | "or" if args.is_empty() => Ok(Value::Null),
            "and" | "or" => {
                if args.is_empty() {
                    return Err(format!("{name} needs at least one argument"));
                }
                let want = name == "or";
                for node in args {
                    if truthy(&eval(node, cur)?) == want {
                        return Ok(Value::Bool(want));
                    }
                }
                Ok(Value::Bool(!want))
            }
            "if" => {
                let cond = truthy(&eval(arg(name, args, 0)?, cur)?);
                if cond {
                    eval(arg(name, args, 1)?, cur)
                } else {
                    match args.get(2) {
                        Some(node) => eval(node, cur),
                        None => Ok(Value::Null),
                    }
                }
            }
            "in" => {
                let needle = eval(arg(name, args, 0)?, cur)?;
                let haystack = eval(arg(name, args, 1)?, cur)?;
                Ok(Value::Bool(contains(&needle, &haystack)?))
            }
            "regex" => {
                let (re, text) = regex_input(name, args, cur)?;
                Ok(Value::Bool(re.is_match(&text, false)?))
            }
            "match" => {
                let (re, text) = regex_input(name, args, cur)?;
                let chars: Vec<char> = text.chars().collect();
                Ok(match re.search(&chars, 0, false)? {
                    Some(m) => match_value(&re, &chars, &m),
                    None => Value::Null,
                })
            }
            "matchAll" => {
                let (re, text) = regex_input(name, args, cur)?;
                let chars: Vec<char> = text.chars().collect();
                let mut out = Vec::new();
                let mut from = 0;
                while let Some(m) = re.search(&chars, from, false)? {
                    from = if m.end == m.start { m.end + 1 } else { m.end };
                    out.push(match_value(&re, &chars, &m));
                    if from > chars.len() {
                        break;
                    }
                }
                Ok(Value::Array(out))
            }
            "abs" => {
                let n = need_number(&eval(arg(name, args, 0)?, cur)?, name)?;
                number_value(n.abs())
            }
            "round" => {
                let n = need_number(&eval(arg(name, args, 0)?, cur)?, name)?;
                let digits = match args.get(1) {
                    Some(node) => need_number(&eval(node, cur)?, name)?,
                    None => 0.0,
                };
                let factor = 10f64.powi(digits.clamp(-300.0, 300.0) as i32);
                number_value((n * factor).round() / factor)
            }
            "number" => match eval(arg(name, args, 0)?, cur)? {
                Value::Number(text) => Ok(Value::Number(text)),
                Value::String(text) => Ok(number_from_text(&text)),
                Value::Bool(b) => Ok(Value::Number(if b { "1" } else { "0" }.to_string())),
                _ => Err("number needs a number, text or boolean".to_string()),
            },
            "string" => {
                let value = eval(arg(name, args, 0)?, cur)?;
                Ok(Value::String(key_string(&value)))
            }
            "boolean" => Ok(Value::Bool(truthy(&eval(arg(name, args, 0)?, cur)?))),
            "eq" | "ne" | "lt" | "lte" | "gt" | "gte" | "add" | "subtract" | "multiply"
            | "divide" | "mod" | "pow" => {
                let op = match name {
                    "eq" => BinOp::Eq,
                    "ne" => BinOp::Ne,
                    "lt" => BinOp::Lt,
                    "lte" => BinOp::Le,
                    "gt" => BinOp::Gt,
                    "gte" => BinOp::Ge,
                    "add" => BinOp::Add,
                    "subtract" => BinOp::Sub,
                    "multiply" => BinOp::Mul,
                    "divide" => BinOp::Div,
                    "mod" => BinOp::Mod,
                    _ => BinOp::Pow,
                };
                let l = eval(arg(name, args, 0)?, cur)?;
                let r = eval(arg(name, args, 1)?, cur)?;
                apply(op, &l, &r)
            }
            "get" => {
                let mut segs = Vec::new();
                for node in args {
                    match eval(node, cur)? {
                        Value::String(key) => segs.push(Seg::Key(key)),
                        value => {
                            let n = need_number(&value, name)?;
                            if n.fract() != 0.0 {
                                return Err("get needs whole-number indexes".to_string());
                            }
                            segs.push(Seg::Index(n as i64));
                        }
                    }
                }
                Ok(walk(cur, &segs).cloned().unwrap_or(Value::Null))
            }
            _ => Err(format!("Unknown function '{name}'")),
        }
    }

    pub(super) fn run(query: &str, input: &Value) -> Result<Value, String> {
        let ast = parse_query(query)?;
        eval(&ast, input)
    }
}
/// JMESPath (jmespath.org): lexer, Pratt parser and evaluator following the
/// specification. Binding powers match the spec's precedence table. Null
/// propagates through subexpressions and projections; projections drop null
/// results. Type errors in function arguments are errors, as the spec requires.
mod jmespath {
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    enum Tok {
        Ident(String),
        Quoted(String),
        Raw(String),
        Lit(Value),
        Num(i64),
        Dot,
        Star,
        LBracket,
        RBracket,
        LBrace,
        RBrace,
        LParen,
        RParen,
        Comma,
        Colon,
        Pipe,
        Or,
        And,
        Not,
        Eq,
        Ne,
        Lt,
        Le,
        Gt,
        Ge,
        Filter,
        At,
        Expref,
        Eof,
    }

    #[derive(Debug, Clone)]
    enum Ast {
        Current,
        Literal(Value),
        Field(String),
        Index(i64),
        Slice {
            start: Option<i64>,
            stop: Option<i64>,
            step: Option<i64>,
        },
        Sub(Box<Ast>, Box<Ast>),
        Pipe(Box<Ast>, Box<Ast>),
        ListProj {
            base: Box<Ast>,
            rhs: Box<Ast>,
        },
        FlattenProj {
            base: Box<Ast>,
            rhs: Box<Ast>,
        },
        FilterProj {
            base: Box<Ast>,
            cond: Box<Ast>,
            rhs: Box<Ast>,
        },
        ValueProj {
            base: Box<Ast>,
            rhs: Box<Ast>,
        },
        MultiList(Vec<Ast>),
        MultiHash(Vec<(String, Ast)>),
        Compare(FilterOp, Box<Ast>, Box<Ast>),
        Not(Box<Ast>),
        And(Box<Ast>, Box<Ast>),
        Or(Box<Ast>, Box<Ast>),
        Func(String, Vec<Ast>),
        Expref(Box<Ast>),
    }

    fn lex(src: &str) -> Result<Vec<(Tok, usize)>, String> {
        let chars: Vec<char> = src.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c.is_whitespace() {
                i += 1;
                continue;
            }
            if out.len() >= MAX_TOKENS {
                return Err(too_long());
            }
            let start = i;
            let next = chars.get(i + 1).copied();
            let (tok, width) = match c {
                '"' => {
                    let (text, end) = read_json_string(&chars, i).map_err(|e| syntax(start, &e))?;
                    (Tok::Quoted(text), end - i)
                }
                '\'' => {
                    let (text, end) = raw_string(&chars, i).map_err(|e| syntax(start, &e))?;
                    (Tok::Raw(text), end - i)
                }
                '`' => {
                    let (value, end) = json_literal(&chars, i).map_err(|e| syntax(start, &e))?;
                    (Tok::Lit(value), end - i)
                }
                '-' | '0'..='9' => {
                    let mut j = i;
                    if c == '-' {
                        j += 1;
                    }
                    let digits = j;
                    while chars.get(j).is_some_and(|d| d.is_ascii_digit()) {
                        j += 1;
                    }
                    if j == digits {
                        return Err(syntax(start, "Expected a number after '-'"));
                    }
                    let text: String = chars[i..j].iter().collect();
                    let n = text
                        .parse::<i64>()
                        .map_err(|_| syntax(start, "Number is out of range"))?;
                    (Tok::Num(n), j - i)
                }
                c if c.is_ascii_alphabetic() || c == '_' => {
                    let mut j = i;
                    while chars
                        .get(j)
                        .is_some_and(|d| d.is_ascii_alphanumeric() || *d == '_')
                    {
                        j += 1;
                    }
                    (Tok::Ident(chars[i..j].iter().collect()), j - i)
                }
                '.' => (Tok::Dot, 1),
                '*' => (Tok::Star, 1),
                '[' => (Tok::LBracket, 1),
                ']' => (Tok::RBracket, 1),
                '{' => (Tok::LBrace, 1),
                '}' => (Tok::RBrace, 1),
                '(' => (Tok::LParen, 1),
                ')' => (Tok::RParen, 1),
                ',' => (Tok::Comma, 1),
                ':' => (Tok::Colon, 1),
                '@' => (Tok::At, 1),
                '?' if start > 0 && chars[start - 1] == '[' => (Tok::Filter, 1),
                '|' if next == Some('|') => (Tok::Or, 2),
                '|' => (Tok::Pipe, 1),
                '&' if next == Some('&') => (Tok::And, 2),
                '&' => (Tok::Expref, 1),
                '!' if next == Some('=') => (Tok::Ne, 2),
                '!' => (Tok::Not, 1),
                '=' if next == Some('=') => (Tok::Eq, 2),
                '<' if next == Some('=') => (Tok::Le, 2),
                '<' => (Tok::Lt, 1),
                '>' if next == Some('=') => (Tok::Ge, 2),
                '>' => (Tok::Gt, 1),
                other => {
                    return Err(syntax(start, &format!("Unexpected character '{other}'")));
                }
            };
            out.push((tok, start));
            i += width;
        }
        out.push((Tok::Eof, chars.len()));
        Ok(out)
    }

    /// A raw string `'...'`: only `\'` and `\\` are escapes.
    fn raw_string(chars: &[char], start: usize) -> Result<(String, usize), String> {
        let mut out = String::new();
        let mut j = start + 1;
        loop {
            match chars.get(j).copied() {
                None => return Err("Unterminated raw string".to_string()),
                Some('\'') => return Ok((out, j + 1)),
                Some('\\') if chars.get(j + 1) == Some(&'\'') => {
                    out.push('\'');
                    j += 2;
                }
                Some('\\') if chars.get(j + 1) == Some(&'\\') => {
                    // A backslash pair is kept as written, so `\\'` closes the string.
                    out.push_str("\\\\");
                    j += 2;
                }
                Some(c) => {
                    out.push(c);
                    j += 1;
                }
            }
        }
    }

    /// A literal `` `json` `` with `` \` `` as an escaped backtick.
    fn json_literal(chars: &[char], start: usize) -> Result<(Value, usize), String> {
        let mut text = String::new();
        let mut j = start + 1;
        loop {
            match chars.get(j).copied() {
                None => return Err("Unterminated literal".to_string()),
                Some('`') => break,
                Some('\\') if chars.get(j + 1) == Some(&'`') => {
                    text.push('`');
                    j += 2;
                }
                Some('\\') => {
                    text.push('\\');
                    if let Some(&next) = chars.get(j + 1) {
                        text.push(next);
                    }
                    j += 2;
                }
                Some(c) => {
                    text.push(c);
                    j += 1;
                }
            }
        }
        match parse(&text) {
            Ok(value) => Ok((value, j + 1)),
            Err(_) => Err("Literal is not valid JSON".to_string()),
        }
    }

    fn symbol(tok: &Tok) -> &'static str {
        match tok {
            Tok::Dot => ".",
            Tok::Star => "*",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::Comma => ",",
            Tok::Colon => ":",
            Tok::Pipe => "|",
            Tok::Or => "||",
            Tok::And => "&&",
            Tok::Not => "!",
            Tok::Eq => "==",
            Tok::Ne => "!=",
            Tok::Lt => "<",
            Tok::Le => "<=",
            Tok::Gt => ">",
            Tok::Ge => ">=",
            Tok::Filter => "?",
            Tok::At => "@",
            Tok::Expref => "&",
            _ => "?",
        }
    }

    fn describe(tok: &Tok) -> String {
        match tok {
            Tok::Eof => "the end of the query".to_string(),
            Tok::Ident(s) | Tok::Quoted(s) => format!("'{s}'"),
            Tok::Num(n) => format!("'{n}'"),
            Tok::Raw(_) => "a raw string".to_string(),
            Tok::Lit(_) => "a literal".to_string(),
            other => format!("'{}'", symbol(other)),
        }
    }

    /// Binding power of a token when it follows an expression (spec table).
    fn lbp(tok: &Tok) -> u8 {
        match tok {
            Tok::Pipe => 1,
            Tok::Or => 2,
            Tok::And => 3,
            Tok::Eq | Tok::Ne | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge => 5,
            Tok::Dot => 40,
            Tok::LBracket => 55,
            _ => 0,
        }
    }

    struct Parser {
        toks: Vec<(Tok, usize)>,
        pos: usize,
        depth: usize,
    }

    impl Parser {
        fn index(&self) -> usize {
            self.pos.min(self.toks.len() - 1)
        }

        fn peek(&self) -> &Tok {
            &self.toks[self.index()].0
        }

        fn peek_at(&self, n: usize) -> &Tok {
            &self.toks[(self.pos + n).min(self.toks.len() - 1)].0
        }

        fn here(&self) -> usize {
            self.toks[self.index()].1
        }

        fn advance(&mut self) {
            if self.pos < self.toks.len() - 1 {
                self.pos += 1;
            }
        }

        fn fail<T>(&self, message: &str) -> Result<T, String> {
            Err(syntax(self.here(), message))
        }

        fn expect(&mut self, tok: &Tok, what: &str) -> Result<(), String> {
            if self.peek() == tok {
                self.advance();
                Ok(())
            } else {
                self.fail(&format!("expected {what}"))
            }
        }

        fn nested<T>(
            &mut self,
            parse: impl FnOnce(&mut Self) -> Result<T, String>,
        ) -> Result<T, String> {
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return Err(too_deep());
            }
            let result = parse(self);
            self.depth -= 1;
            result
        }

        /// Pratt parser: `nud` starts an expression, `led` extends it while the
        /// next token binds tighter than `bp`.
        fn expr(&mut self, bp: u8) -> Result<Ast, String> {
            self.nested(|p| {
                let mut left = p.nud()?;
                while bp < p.infix_bp() {
                    left = p.led(left)?;
                }
                Ok(left)
            })
        }

        /// Binding power of the next token as an infix operator. A `[` depends
        /// on what follows it: `[]` flattens (9), `[?` filters (21), while an
        /// index or `[*]` keeps the bracket power (55).
        fn infix_bp(&self) -> u8 {
            if *self.peek() == Tok::LBracket {
                match self.peek_at(1) {
                    Tok::RBracket => 9,
                    Tok::Filter => 21,
                    _ => 55,
                }
            } else {
                lbp(self.peek())
            }
        }

        fn nud(&mut self) -> Result<Ast, String> {
            let at = self.here();
            let tok = self.peek().clone();
            match tok {
                Tok::Ident(name) => {
                    self.advance();
                    if *self.peek() == Tok::LParen {
                        self.advance();
                        let args = self.expr_list(&Tok::RParen)?;
                        return Ok(Ast::Func(name, args));
                    }
                    Ok(Ast::Field(name))
                }
                Tok::Quoted(name) => {
                    self.advance();
                    Ok(Ast::Field(name))
                }
                Tok::Raw(text) => {
                    self.advance();
                    Ok(Ast::Literal(Value::String(text)))
                }
                Tok::Lit(value) => {
                    self.advance();
                    Ok(Ast::Literal(value))
                }
                Tok::At => {
                    self.advance();
                    Ok(Ast::Current)
                }
                Tok::Star => {
                    self.advance();
                    let rhs = self.projection_rhs(20)?;
                    Ok(Ast::ValueProj {
                        base: Box::new(Ast::Current),
                        rhs: Box::new(rhs),
                    })
                }
                Tok::Not => {
                    self.advance();
                    Ok(Ast::Not(Box::new(self.expr(45)?)))
                }
                Tok::Expref => {
                    self.advance();
                    Ok(Ast::Expref(Box::new(self.expr(0)?)))
                }
                Tok::LParen => {
                    self.advance();
                    let inner = self.expr(0)?;
                    self.expect(&Tok::RParen, "')'")?;
                    Ok(inner)
                }
                Tok::LBrace => self.multi_hash(),
                Tok::LBracket => self.bracket_nud(),
                other => Err(syntax(at, &format!("Unexpected {}", describe(&other)))),
            }
        }

        /// A bracket at the start of an expression: index, slice, flatten,
        /// `[*]`, filter or multi-select list, applied to the current node.
        fn bracket_nud(&mut self) -> Result<Ast, String> {
            let next = self.peek_at(1).clone();
            let after = self.peek_at(2).clone();
            match next {
                Tok::Num(_) | Tok::Colon => {
                    self.advance();
                    let node = self.index_body()?;
                    if matches!(node, Ast::Slice { .. }) {
                        let rhs = self.projection_rhs(20)?;
                        Ok(Ast::ListProj {
                            base: Box::new(node),
                            rhs: Box::new(rhs),
                        })
                    } else {
                        Ok(node)
                    }
                }
                Tok::RBracket => {
                    self.advance();
                    self.advance();
                    let rhs = self.projection_rhs(9)?;
                    Ok(Ast::FlattenProj {
                        base: Box::new(Ast::Current),
                        rhs: Box::new(rhs),
                    })
                }
                Tok::Star if after == Tok::RBracket => {
                    self.advance();
                    self.advance();
                    self.advance();
                    let rhs = self.projection_rhs(20)?;
                    Ok(Ast::ListProj {
                        base: Box::new(Ast::Current),
                        rhs: Box::new(rhs),
                    })
                }
                Tok::Filter => {
                    self.advance();
                    self.advance();
                    let cond = self.expr(0)?;
                    self.expect(&Tok::RBracket, "']'")?;
                    let rhs = self.projection_rhs(21)?;
                    Ok(Ast::FilterProj {
                        base: Box::new(Ast::Current),
                        cond: Box::new(cond),
                        rhs: Box::new(rhs),
                    })
                }
                _ => {
                    self.advance();
                    Ok(Ast::MultiList(self.expr_list(&Tok::RBracket)?))
                }
            }
        }

        /// The inside of `[...]` for an index or slice. The `[` is consumed.
        fn index_body(&mut self) -> Result<Ast, String> {
            let first = self.opt_number()?;
            let node = if *self.peek() == Tok::Colon {
                self.advance();
                let stop = self.opt_number()?;
                let step = if *self.peek() == Tok::Colon {
                    self.advance();
                    self.opt_number()?
                } else {
                    None
                };
                Ast::Slice {
                    start: first,
                    stop,
                    step,
                }
            } else {
                match first {
                    Some(n) => Ast::Index(n),
                    None => return self.fail("expected an index or a slice"),
                }
            };
            self.expect(&Tok::RBracket, "']'")?;
            Ok(node)
        }

        fn opt_number(&mut self) -> Result<Option<i64>, String> {
            match *self.peek() {
                Tok::Num(n) => {
                    self.advance();
                    Ok(Some(n))
                }
                _ => Ok(None),
            }
        }

        fn multi_hash(&mut self) -> Result<Ast, String> {
            self.advance();
            let mut entries = Vec::new();
            loop {
                let key = match self.peek().clone() {
                    Tok::Ident(s) | Tok::Quoted(s) => {
                        self.advance();
                        s
                    }
                    _ => return self.fail("expected a key name"),
                };
                self.expect(&Tok::Colon, "':'")?;
                let value = self.expr(0)?;
                entries.push((key, value));
                if *self.peek() == Tok::Comma {
                    self.advance();
                    continue;
                }
                self.expect(&Tok::RBrace, "'}'")?;
                return Ok(Ast::MultiHash(entries));
            }
        }

        /// Comma-separated expressions up to `close`; the opening token is consumed.
        fn expr_list(&mut self, close: &Tok) -> Result<Vec<Ast>, String> {
            let mut items = Vec::new();
            if *self.peek() == *close {
                self.advance();
                return Ok(items);
            }
            loop {
                items.push(self.expr(0)?);
                if *self.peek() == Tok::Comma {
                    self.advance();
                    continue;
                }
                self.expect(close, "',' or the closing bracket")?;
                return Ok(items);
            }
        }

        /// The right-hand side of a projection. Starts after `[*]`, `[]`, `[?..]`
        /// or `.*`. `bp` is the projection's binding power, so `.a.b` and `[0]`
        /// belong to each projected item while `|` and comparisons end it.
        fn projection_rhs(&mut self, bp: u8) -> Result<Ast, String> {
            if *self.peek() == Tok::Dot {
                self.advance();
                self.check_dot_target()?;
                self.expr(bp)
            } else if *self.peek() == Tok::LBracket && *self.peek_at(1) != Tok::RBracket {
                // `[]` after a projection is a new flatten, so it ends this one.
                self.expr(bp)
            } else {
                Ok(Ast::Current)
            }
        }

        /// After a `.`: a name, `*`, `@`, `{`, or a `[` that opens a multi-select list.
        fn check_dot_target(&self) -> Result<(), String> {
            let ok = match self.peek() {
                Tok::Ident(_) | Tok::Quoted(_) | Tok::Star | Tok::At | Tok::LBrace => true,
                Tok::LBracket => !matches!(
                    self.peek_at(1),
                    Tok::Num(_) | Tok::Colon | Tok::Filter | Tok::RBracket
                ),
                _ => false,
            };
            if ok {
                Ok(())
            } else {
                self.fail("expected a name, '*', '@', '{' or a multi-select list after '.'")
            }
        }

        fn led(&mut self, left: Ast) -> Result<Ast, String> {
            let tok = self.peek().clone();
            match tok {
                Tok::Dot => {
                    self.advance();
                    self.check_dot_target()?;
                    match self.peek().clone() {
                        Tok::Star => {
                            self.advance();
                            let rhs = self.projection_rhs(20)?;
                            Ok(Ast::ValueProj {
                                base: Box::new(left),
                                rhs: Box::new(rhs),
                            })
                        }
                        Tok::Ident(_) | Tok::Quoted(_) | Tok::At | Tok::LBrace | Tok::LBracket => {
                            let rhs = self.expr(40)?;
                            Ok(Ast::Sub(Box::new(left), Box::new(rhs)))
                        }
                        _ => self.fail("expected a name, '*', '@', '[' or '{' after '.'"),
                    }
                }
                Tok::LBracket => {
                    let next = self.peek_at(1).clone();
                    let after = self.peek_at(2).clone();
                    match next {
                        Tok::Num(_) | Tok::Colon => {
                            self.advance();
                            let node = self.index_body()?;
                            if matches!(node, Ast::Slice { .. }) {
                                let rhs = self.projection_rhs(20)?;
                                Ok(Ast::ListProj {
                                    base: Box::new(Ast::Sub(Box::new(left), Box::new(node))),
                                    rhs: Box::new(rhs),
                                })
                            } else {
                                Ok(Ast::Sub(Box::new(left), Box::new(node)))
                            }
                        }
                        Tok::RBracket => {
                            self.advance();
                            self.advance();
                            let rhs = self.projection_rhs(9)?;
                            Ok(Ast::FlattenProj {
                                base: Box::new(left),
                                rhs: Box::new(rhs),
                            })
                        }
                        Tok::Star if after == Tok::RBracket => {
                            self.advance();
                            self.advance();
                            self.advance();
                            let rhs = self.projection_rhs(20)?;
                            Ok(Ast::ListProj {
                                base: Box::new(left),
                                rhs: Box::new(rhs),
                            })
                        }
                        Tok::Filter => {
                            self.advance();
                            self.advance();
                            let cond = self.expr(0)?;
                            self.expect(&Tok::RBracket, "']'")?;
                            let rhs = self.projection_rhs(21)?;
                            Ok(Ast::FilterProj {
                                base: Box::new(left),
                                cond: Box::new(cond),
                                rhs: Box::new(rhs),
                            })
                        }
                        _ => self.fail("expected an index, slice, '*', '?' or ']' after '['"),
                    }
                }
                Tok::Pipe => {
                    self.advance();
                    let rhs = self.expr(1)?;
                    Ok(Ast::Pipe(Box::new(left), Box::new(rhs)))
                }
                Tok::Or => {
                    self.advance();
                    let rhs = self.expr(2)?;
                    Ok(Ast::Or(Box::new(left), Box::new(rhs)))
                }
                Tok::And => {
                    self.advance();
                    let rhs = self.expr(3)?;
                    Ok(Ast::And(Box::new(left), Box::new(rhs)))
                }
                Tok::Eq | Tok::Ne | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge => {
                    self.advance();
                    let op = match tok {
                        Tok::Eq => FilterOp::Eq,
                        Tok::Ne => FilterOp::Ne,
                        Tok::Lt => FilterOp::Lt,
                        Tok::Le => FilterOp::Le,
                        Tok::Gt => FilterOp::Gt,
                        _ => FilterOp::Ge,
                    };
                    let rhs = self.expr(5)?;
                    Ok(Ast::Compare(op, Box::new(left), Box::new(rhs)))
                }
                _ => self.fail("Unexpected token"),
            }
        }
    }

    fn parse_query(src: &str) -> Result<Ast, String> {
        let toks = lex(src)?;
        let mut parser = Parser {
            toks,
            pos: 0,
            depth: 0,
        };
        let ast = parser.expr(0)?;
        if *parser.peek() != Tok::Eof {
            let found = describe(parser.peek());
            return parser.fail(&format!("Unexpected {found}"));
        }
        Ok(ast)
    }

    fn truthy(value: &Value) -> bool {
        match value {
            Value::Null | Value::Bool(false) => false,
            Value::String(s) => !s.is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Object(entries) => !entries.is_empty(),
            _ => true,
        }
    }

    fn compare(op: FilterOp, l: &Value, r: &Value) -> Value {
        match op {
            FilterOp::Eq => Value::Bool(json_equal(l, r)),
            FilterOp::Ne => Value::Bool(!json_equal(l, r)),
            _ => match (number_of(l), number_of(r)) {
                (Some(a), Some(b)) => Value::Bool(match op {
                    FilterOp::Lt => a < b,
                    FilterOp::Le => a <= b,
                    FilterOp::Gt => a > b,
                    _ => a >= b,
                }),
                _ => Value::Null,
            },
        }
    }

    fn project(items: &[Value], rhs: &Ast) -> Result<Value, String> {
        let mut out = Vec::new();
        for item in items {
            let value = eval(rhs, item)?;
            if !matches!(value, Value::Null) {
                out.push(value);
            }
        }
        Ok(Value::Array(out))
    }

    /// Evaluates a node. Each arm delegates to a helper so the frame of this
    /// recursive function stays small (chains of nodes recurse through it).
    fn eval(ast: &Ast, input: &Value) -> Result<Value, String> {
        match ast {
            Ast::Current => Ok(input.clone()),
            Ast::Literal(value) => Ok(value.clone()),
            Ast::Field(name) => Ok(input.member(name).cloned().unwrap_or(Value::Null)),
            Ast::Index(n) => Ok(index_value(input, *n)),
            Ast::Slice { start, stop, step } => slice_value(input, *start, *stop, *step),
            Ast::Sub(left, right) => sub_value(left, right, input),
            Ast::Pipe(left, right) => {
                let value = eval(left, input)?;
                eval(right, &value)
            }
            Ast::ListProj { base, rhs } => list_projection(base, rhs, input),
            Ast::FlattenProj { base, rhs } => flatten_projection(base, rhs, input),
            Ast::FilterProj { base, cond, rhs } => filter_projection(base, cond, rhs, input),
            Ast::ValueProj { base, rhs } => value_projection(base, rhs, input),
            Ast::MultiList(items) => multi_list(items, input),
            Ast::MultiHash(entries) => multi_hash(entries, input),
            Ast::Compare(op, left, right) => compare_nodes(*op, left, right, input),
            Ast::Not(inner) => Ok(Value::Bool(!truthy(&eval(inner, input)?))),
            Ast::And(left, right) => logical(left, right, input, false),
            Ast::Or(left, right) => logical(left, right, input, true),
            Ast::Func(name, args) => call(name, args, input),
            Ast::Expref(_) => {
                Err("An expression reference is only valid as a function argument".to_string())
            }
        }
    }

    fn index_value(input: &Value, n: i64) -> Value {
        match input {
            Value::Array(items) => index_in(n, items.len())
                .and_then(|i| items.get(i))
                .cloned()
                .unwrap_or(Value::Null),
            _ => Value::Null,
        }
    }

    fn slice_value(
        input: &Value,
        start: Option<i64>,
        stop: Option<i64>,
        step: Option<i64>,
    ) -> Result<Value, String> {
        match input {
            Value::Array(items) => {
                let picked = slice_indices(items.len(), start, stop, step)?;
                Ok(Value::Array(
                    picked
                        .into_iter()
                        .filter_map(|i| items.get(i).cloned())
                        .collect(),
                ))
            }
            _ => Ok(Value::Null),
        }
    }

    /// `left.right`: null on the left stops the chain.
    fn sub_value(left: &Ast, right: &Ast, input: &Value) -> Result<Value, String> {
        let value = eval(left, input)?;
        if matches!(value, Value::Null) {
            return Ok(Value::Null);
        }
        eval(right, &value)
    }

    fn list_projection(base: &Ast, rhs: &Ast, input: &Value) -> Result<Value, String> {
        match eval(base, input)? {
            Value::Array(items) => project(&items, rhs),
            _ => Ok(Value::Null),
        }
    }

    fn flatten_projection(base: &Ast, rhs: &Ast, input: &Value) -> Result<Value, String> {
        match eval(base, input)? {
            Value::Array(items) => {
                let mut flat = Vec::new();
                for item in items {
                    match item {
                        Value::Array(inner) => flat.extend(inner),
                        other => flat.push(other),
                    }
                }
                project(&flat, rhs)
            }
            _ => Ok(Value::Null),
        }
    }

    fn filter_projection(
        base: &Ast,
        cond: &Ast,
        rhs: &Ast,
        input: &Value,
    ) -> Result<Value, String> {
        match eval(base, input)? {
            Value::Array(items) => {
                let mut kept = Vec::new();
                for item in items {
                    if truthy(&eval(cond, &item)?) {
                        kept.push(item);
                    }
                }
                project(&kept, rhs)
            }
            _ => Ok(Value::Null),
        }
    }

    fn value_projection(base: &Ast, rhs: &Ast, input: &Value) -> Result<Value, String> {
        match eval(base, input)? {
            Value::Object(entries) => {
                let values: Vec<Value> = entries.into_iter().map(|(_, v)| v).collect();
                project(&values, rhs)
            }
            _ => Ok(Value::Null),
        }
    }

    fn multi_list(items: &[Ast], input: &Value) -> Result<Value, String> {
        if matches!(input, Value::Null) {
            return Ok(Value::Null);
        }
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(eval(item, input)?);
        }
        Ok(Value::Array(out))
    }

    fn multi_hash(entries: &[(String, Ast)], input: &Value) -> Result<Value, String> {
        if matches!(input, Value::Null) {
            return Ok(Value::Null);
        }
        let mut out = Vec::with_capacity(entries.len());
        for (key, value) in entries {
            out.push((key.clone(), eval(value, input)?));
        }
        Ok(Value::Object(out))
    }

    fn compare_nodes(
        op: FilterOp,
        left: &Ast,
        right: &Ast,
        input: &Value,
    ) -> Result<Value, String> {
        let l = eval(left, input)?;
        let r = eval(right, input)?;
        Ok(compare(op, &l, &r))
    }

    /// `and` (`is_or` false) returns the left value when it is falsy;
    /// `or` (`is_or` true) returns it when truthy. Otherwise the right side.
    fn logical(left: &Ast, right: &Ast, input: &Value, is_or: bool) -> Result<Value, String> {
        let l = eval(left, input)?;
        if truthy(&l) == is_or {
            Ok(l)
        } else {
            eval(right, input)
        }
    }

    /// Argument count limits per built-in function, or `None` for unknown names.
    fn arity(name: &str) -> Option<(usize, usize)> {
        Some(match name {
            "abs" | "avg" | "ceil" | "floor" | "keys" | "length" | "max" | "min" | "reverse"
            | "sort" | "sum" | "to_array" | "to_number" | "to_string" | "type" | "values" => (1, 1),
            "contains" | "ends_with" | "join" | "map" | "max_by" | "min_by" | "sort_by"
            | "starts_with" => (2, 2),
            "merge" => (0, usize::MAX),
            "not_null" => (1, usize::MAX),
            _ => return None,
        })
    }

    fn invalid(name: &str) -> String {
        format!("Invalid argument type for {name}")
    }

    fn arg_value(args: &[Ast], i: usize, input: &Value) -> Result<Value, String> {
        match args.get(i) {
            Some(node) => eval(node, input),
            None => Err("Missing function argument".to_string()),
        }
    }

    fn expref<'a>(name: &str, args: &'a [Ast], i: usize) -> Result<&'a Ast, String> {
        match args.get(i) {
            Some(Ast::Expref(inner)) => Ok(&**inner),
            _ => Err(format!(
                "{name} needs an expression reference such as &name"
            )),
        }
    }

    fn array_arg(name: &str, args: &[Ast], i: usize, input: &Value) -> Result<Vec<Value>, String> {
        match arg_value(args, i, input)? {
            Value::Array(items) => Ok(items),
            _ => Err(invalid(name)),
        }
    }

    fn number_arg(name: &str, args: &[Ast], i: usize, input: &Value) -> Result<f64, String> {
        number_of(&arg_value(args, i, input)?).ok_or_else(|| invalid(name))
    }

    fn numbers_of(name: &str, items: &[Value]) -> Result<Vec<f64>, String> {
        items
            .iter()
            .map(|item| number_of(item).ok_or_else(|| invalid(name)))
            .collect()
    }

    /// Ordering for sort keys (numbers or strings). Mixed types are rejected earlier.
    fn key_order(a: &Value, b: &Value) -> Ordering {
        match (number_of(a), number_of(b)) {
            (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
            _ => match (a, b) {
                (Value::String(x), Value::String(y)) => x.cmp(y),
                _ => Ordering::Equal,
            },
        }
    }

    /// Keys must all be numbers or all be strings.
    fn check_keys(name: &str, keys: &[Value]) -> Result<(), String> {
        let all_numbers = keys.iter().all(|k| number_of(k).is_some());
        let all_strings = keys.iter().all(|k| matches!(k, Value::String(_)));
        if all_numbers || all_strings {
            Ok(())
        } else {
            Err(format!("{name} needs all numbers or all strings"))
        }
    }

    fn call(name: &str, args: &[Ast], input: &Value) -> Result<Value, String> {
        let Some((min, max)) = arity(name) else {
            return Err(format!("Unknown function '{name}'"));
        };
        if args.len() < min || args.len() > max {
            return Err(format!("Invalid number of arguments for {name}"));
        }
        match name {
            "abs" => number_value(number_arg(name, args, 0, input)?.abs()),
            "ceil" => number_value(number_arg(name, args, 0, input)?.ceil()),
            "floor" => number_value(number_arg(name, args, 0, input)?.floor()),
            "avg" => {
                let nums = numbers_of(name, &array_arg(name, args, 0, input)?)?;
                if nums.is_empty() {
                    Ok(Value::Null)
                } else {
                    number_value(nums.iter().sum::<f64>() / nums.len() as f64)
                }
            }
            "sum" => {
                let nums = numbers_of(name, &array_arg(name, args, 0, input)?)?;
                number_value(nums.iter().sum())
            }
            "contains" => {
                let subject = arg_value(args, 0, input)?;
                let search = arg_value(args, 1, input)?;
                match (&subject, &search) {
                    (Value::Array(items), _) => Ok(Value::Bool(
                        items.iter().any(|item| json_equal(item, &search)),
                    )),
                    (Value::String(text), Value::String(part)) => {
                        Ok(Value::Bool(text.contains(part.as_str())))
                    }
                    _ => Err(invalid(name)),
                }
            }
            "starts_with" | "ends_with" => {
                let subject = arg_value(args, 0, input)?;
                let affix = arg_value(args, 1, input)?;
                match (subject, affix) {
                    (Value::String(text), Value::String(part)) => {
                        Ok(Value::Bool(if name == "starts_with" {
                            text.starts_with(part.as_str())
                        } else {
                            text.ends_with(part.as_str())
                        }))
                    }
                    _ => Err(invalid(name)),
                }
            }
            "join" => {
                let glue = match arg_value(args, 0, input)? {
                    Value::String(glue) => glue,
                    _ => return Err(invalid(name)),
                };
                let mut parts = Vec::new();
                for item in array_arg(name, args, 1, input)? {
                    match item {
                        Value::String(s) => parts.push(s),
                        _ => return Err(invalid(name)),
                    }
                }
                Ok(Value::String(parts.join(&glue)))
            }
            "keys" => match arg_value(args, 0, input)? {
                Value::Object(entries) => Ok(Value::Array(
                    entries.into_iter().map(|(k, _)| Value::String(k)).collect(),
                )),
                _ => Err(invalid(name)),
            },
            "values" => match arg_value(args, 0, input)? {
                Value::Object(entries) => {
                    Ok(Value::Array(entries.into_iter().map(|(_, v)| v).collect()))
                }
                _ => Err(invalid(name)),
            },
            "length" => match arg_value(args, 0, input)? {
                Value::Array(items) => Ok(Value::Number(items.len().to_string())),
                Value::Object(entries) => Ok(Value::Number(entries.len().to_string())),
                Value::String(text) => Ok(Value::Number(text.chars().count().to_string())),
                _ => Err(invalid(name)),
            },
            "map" => {
                let f = expref(name, args, 0)?;
                let items = array_arg(name, args, 1, input)?;
                let mut out = Vec::with_capacity(items.len());
                for item in &items {
                    out.push(eval(f, item)?);
                }
                Ok(Value::Array(out))
            }
            "max" | "min" => {
                let items = array_arg(name, args, 0, input)?;
                let is_max = name == "max";
                if items.is_empty() {
                    return Ok(Value::Null);
                }
                let numeric = items.iter().all(|i| number_of(i).is_some());
                let textual = items.iter().all(|i| matches!(i, Value::String(_)));
                if !numeric && !textual {
                    return Err(format!("{name} needs all numbers or all strings"));
                }
                let best = items.iter().reduce(|best, v| {
                    let order = key_order(v, best);
                    if (is_max && order == Ordering::Greater)
                        || (!is_max && order == Ordering::Less)
                    {
                        v
                    } else {
                        best
                    }
                });
                Ok(best.cloned().unwrap_or(Value::Null))
            }
            "max_by" | "min_by" => {
                let items = array_arg(name, args, 0, input)?;
                let f = expref(name, args, 1)?;
                let mut keys = Vec::with_capacity(items.len());
                for item in &items {
                    keys.push(eval(f, item)?);
                }
                check_keys(name, &keys)?;
                let is_max = name == "max_by";
                let mut best: Option<usize> = None;
                for (i, key) in keys.iter().enumerate() {
                    best = match best {
                        None => Some(i),
                        Some(b) => {
                            let order = key_order(key, &keys[b]);
                            if (is_max && order == Ordering::Greater)
                                || (!is_max && order == Ordering::Less)
                            {
                                Some(i)
                            } else {
                                Some(b)
                            }
                        }
                    };
                }
                Ok(best
                    .and_then(|b| items.get(b).cloned())
                    .unwrap_or(Value::Null))
            }
            "sort" => {
                let mut items = array_arg(name, args, 0, input)?;
                check_keys(name, &items)?;
                items.sort_by(key_order);
                Ok(Value::Array(items))
            }
            "sort_by" => {
                let items = array_arg(name, args, 0, input)?;
                let f = expref(name, args, 1)?;
                let mut keyed = Vec::with_capacity(items.len());
                for item in items {
                    keyed.push((eval(f, &item)?, item));
                }
                let keys: Vec<Value> = keyed.iter().map(|(k, _)| k.clone()).collect();
                check_keys(name, &keys)?;
                keyed.sort_by(|a, b| key_order(&a.0, &b.0));
                Ok(Value::Array(keyed.into_iter().map(|(_, v)| v).collect()))
            }
            "merge" => {
                let mut merged: Vec<(String, Value)> = Vec::new();
                for i in 0..args.len() {
                    let Value::Object(entries) = arg_value(args, i, input)? else {
                        return Err(invalid(name));
                    };
                    for (key, value) in entries {
                        match merged.iter().position(|(k, _)| *k == key) {
                            Some(p) => merged[p].1 = value,
                            None => merged.push((key, value)),
                        }
                    }
                }
                Ok(Value::Object(merged))
            }
            "not_null" => {
                for i in 0..args.len() {
                    let value = arg_value(args, i, input)?;
                    if !matches!(value, Value::Null) {
                        return Ok(value);
                    }
                }
                Ok(Value::Null)
            }
            "reverse" => match arg_value(args, 0, input)? {
                Value::Array(mut items) => {
                    items.reverse();
                    Ok(Value::Array(items))
                }
                Value::String(text) => Ok(Value::String(text.chars().rev().collect())),
                _ => Err(invalid(name)),
            },
            "to_array" => match arg_value(args, 0, input)? {
                Value::Array(items) => Ok(Value::Array(items)),
                other => Ok(Value::Array(vec![other])),
            },
            "to_number" => match arg_value(args, 0, input)? {
                value @ Value::Number(_) => Ok(value),
                Value::String(text) => match parse(&text) {
                    Ok(value @ Value::Number(_)) => Ok(value),
                    _ => Ok(Value::Null),
                },
                _ => Ok(Value::Null),
            },
            "to_string" => match arg_value(args, 0, input)? {
                Value::String(text) => Ok(Value::String(text)),
                other => Ok(Value::String(other.to_compact())),
            },
            "type" => {
                let kind = match arg_value(args, 0, input)? {
                    Value::Null => "null",
                    Value::Bool(_) => "boolean",
                    Value::Number(_) => "number",
                    Value::String(_) => "string",
                    Value::Array(_) => "array",
                    Value::Object(_) => "object",
                };
                Ok(Value::String(kind.to_string()))
            }
            _ => Err(format!("Unknown function '{name}'")),
        }
    }

    pub(super) fn run(query: &str, input: &Value) -> Result<Value, String> {
        let ast = parse_query(query)?;
        eval(&ast, input)
    }
}
/// JSONPath (RFC 9535).
///
/// Results are always an array of matched nodes. A segment's matches come in the
/// order its selectors list them (`[2,0]` gives the third item first), and a
/// descendant segment visits each node before its children, so `..` results are
/// in document order. A key that appears twice in an object matches both entries.
mod jsonpath {
    use super::*;

    #[derive(Debug)]
    enum Sel {
        Name(String),
        Index(i64),
        Wild,
        Slice(Option<i64>, Option<i64>, Option<i64>),
        Filter(Expr),
    }

    #[derive(Debug)]
    enum Seg {
        Child(Vec<Sel>),
        Desc(Vec<Sel>),
    }

    #[derive(Debug)]
    struct Query {
        absolute: bool,
        segs: Vec<Seg>,
    }

    #[derive(Debug)]
    enum Expr {
        Or(Box<Expr>, Box<Expr>),
        And(Box<Expr>, Box<Expr>),
        Not(Box<Expr>),
        Exists(Query),
        Cmp(Operand, FilterOp, Operand),
        Match {
            subject: Operand,
            pattern: Operand,
            full: bool,
        },
    }

    #[derive(Debug)]
    enum Operand {
        Lit(Value),
        Query(Query),
        Length(Box<Operand>),
        Count(Query),
        ValueOf(Query),
    }

    /// A parsed comparable or test, before it is known which one it is.
    enum Term {
        Lit(Value),
        Query(Query),
        ValueFn(Operand),
        LogicalFn(Expr),
    }

    fn operand_of(term: Term) -> Result<Operand, String> {
        match term {
            Term::Lit(value) => Ok(Operand::Lit(value)),
            Term::Query(query) if is_singular(&query) => Ok(Operand::Query(query)),
            Term::Query(_) => Err(
                "A filter path that can select several values cannot be compared or passed to length(), match() or search()"
                    .to_string(),
            ),
            Term::ValueFn(op) => Ok(op),
            Term::LogicalFn(_) => {
                Err("match() and search() results cannot be compared".to_string())
            }
        }
    }

    /// Singular queries select at most one node: only name and index selectors, no descendants.
    fn is_singular(query: &Query) -> bool {
        query.segs.iter().all(|seg| match seg {
            Seg::Child(sels) => matches!(sels.as_slice(), [Sel::Name(_)] | [Sel::Index(_)]),
            Seg::Desc(_) => false,
        })
    }

    /// Largest integer RFC 9535 allows in indices and slices (2^53 - 1).
    const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

    fn is_name_char(c: char, first: bool) -> bool {
        c == '_' || c.is_ascii_alphabetic() || !c.is_ascii() || (!first && c.is_ascii_digit())
    }

    struct Parser {
        chars: Vec<char>,
        pos: usize,
        depth: usize,
    }

    impl Parser {
        fn peek(&self) -> Option<char> {
            self.chars.get(self.pos).copied()
        }

        fn peek_at(&self, n: usize) -> Option<char> {
            self.chars.get(self.pos + n).copied()
        }

        fn fail<T>(&self, message: &str) -> Result<T, String> {
            Err(syntax(self.pos, message))
        }

        fn eat(&mut self, c: char) -> bool {
            if self.peek() == Some(c) {
                self.pos += 1;
                true
            } else {
                false
            }
        }

        fn expect(&mut self, c: char) -> Result<(), String> {
            if self.eat(c) {
                Ok(())
            } else {
                self.fail(&format!("expected '{c}'"))
            }
        }

        fn skip_ws(&mut self) {
            while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
                self.pos += 1;
            }
        }

        fn nested<T>(
            &mut self,
            parse: impl FnOnce(&mut Self) -> Result<T, String>,
        ) -> Result<T, String> {
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return Err(too_deep());
            }
            let result = parse(self);
            self.depth -= 1;
            result
        }

        /// Segments after `$` or `@`. Stops at the first character that cannot
        /// start a segment.
        fn segments(&mut self) -> Result<Vec<Seg>, String> {
            let mut segs = Vec::new();
            loop {
                // Whitespace may separate segments; without a segment after it, leave it alone.
                let before = self.pos;
                self.skip_ws();
                if !matches!(self.peek(), Some('.' | '[')) {
                    self.pos = before;
                    return Ok(segs);
                }
                if self.peek() == Some('.') && self.peek_at(1) == Some('.') {
                    self.pos += 2;
                    if self.peek() == Some('[') {
                        segs.push(Seg::Desc(self.bracket()?));
                    } else {
                        let sel = self.dot_selector()?;
                        segs.push(Seg::Desc(vec![sel]));
                    }
                } else if self.peek() == Some('.') {
                    self.pos += 1;
                    let sel = self.dot_selector()?;
                    segs.push(Seg::Child(vec![sel]));
                } else if self.peek() == Some('[') {
                    segs.push(Seg::Child(self.bracket()?));
                } else {
                    return Ok(segs);
                }
            }
        }

        fn dot_selector(&mut self) -> Result<Sel, String> {
            if self.eat('*') {
                return Ok(Sel::Wild);
            }
            let start = self.pos;
            while let Some(c) = self.peek() {
                if !is_name_char(c, self.pos == start) {
                    break;
                }
                self.pos += 1;
            }
            if self.pos == start {
                return self.fail("Expected a property name after '.'");
            }
            Ok(Sel::Name(self.chars[start..self.pos].iter().collect()))
        }

        fn bracket(&mut self) -> Result<Vec<Sel>, String> {
            self.expect('[')?;
            let mut sels = Vec::new();
            loop {
                self.skip_ws();
                sels.push(self.selector()?);
                self.skip_ws();
                if self.eat(',') {
                    continue;
                }
                self.expect(']')?;
                return Ok(sels);
            }
        }

        fn selector(&mut self) -> Result<Sel, String> {
            match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    Ok(Sel::Wild)
                }
                Some('?') => {
                    self.pos += 1;
                    self.skip_ws();
                    Ok(Sel::Filter(self.nested(|p| p.logical_or())?))
                }
                Some('\'' | '"') => Ok(Sel::Name(self.string()?)),
                Some(c) if c == '-' || c == ':' || c.is_ascii_digit() => self.index_or_slice(),
                _ => self.fail("Expected a name, an index, a slice, * or a ?filter"),
            }
        }

        fn index_or_slice(&mut self) -> Result<Sel, String> {
            let first = self.int_opt()?;
            self.skip_ws();
            if self.eat(':') {
                self.skip_ws();
                let stop = self.int_opt()?;
                self.skip_ws();
                let step = if self.eat(':') {
                    self.skip_ws();
                    self.int_opt()?
                } else {
                    None
                };
                return Ok(Sel::Slice(first, stop, step));
            }
            match first {
                Some(index) => Ok(Sel::Index(index)),
                None => self.fail("Expected an index"),
            }
        }

        fn int_opt(&mut self) -> Result<Option<i64>, String> {
            let start = self.pos;
            self.eat('-');
            let digits = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.pos += 1;
            }
            let count = self.pos - digits;
            if count == 0 {
                self.pos = start;
                return Ok(None);
            }
            let text: String = self.chars[start..self.pos].iter().collect();
            if text == "-0" || (self.chars[digits] == '0' && count > 1) {
                return self.fail("Index must not have leading zeros or be -0");
            }
            // RFC 9535 limits indices to the exact-integer range of I-JSON.
            match text.parse::<i64>() {
                Ok(n) if n.unsigned_abs() <= MAX_SAFE_INTEGER => Ok(Some(n)),
                _ => self.fail("Index is out of range"),
            }
        }

        /// A quoted name with `\b \f \n \r \t \/ \\ \' \"` and `\uXXXX` escapes.
        fn string(&mut self) -> Result<String, String> {
            let quote = self.peek().unwrap_or('\'');
            self.pos += 1;
            let mut out = String::new();
            loop {
                let Some(c) = self.peek() else {
                    return self.fail("Unterminated string");
                };
                self.pos += 1;
                if c == quote {
                    return Ok(out);
                }
                if (c as u32) < 0x20 {
                    return Err(syntax(self.pos - 1, "Control character in string"));
                }
                if c != '\\' {
                    out.push(c);
                    continue;
                }
                let escape_at = self.pos - 1;
                let Some(e) = self.peek() else {
                    return self.fail("Unterminated string");
                };
                self.pos += 1;
                match e {
                    'b' => out.push('\u{8}'),
                    'f' => out.push('\u{c}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\'' if quote != '\'' => {
                        return Err(syntax(escape_at, "Invalid escape sequence"));
                    }
                    '"' if quote != '"' => {
                        return Err(syntax(escape_at, "Invalid escape sequence"));
                    }
                    '/' | '\\' | '\'' | '"' => out.push(e),
                    'u' => {
                        let hi = self.hex4()?;
                        let code = if (0xD800..0xDC00).contains(&hi) {
                            if self.peek() != Some('\\') || self.peek_at(1) != Some('u') {
                                return Err(syntax(escape_at, "Unpaired surrogate in \\u escape"));
                            }
                            self.pos += 2;
                            let lo = self.hex4()?;
                            if !(0xDC00..0xE000).contains(&lo) {
                                return Err(syntax(escape_at, "Invalid surrogate pair"));
                            }
                            0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                        } else if (0xDC00..0xE000).contains(&hi) {
                            return Err(syntax(escape_at, "Unpaired surrogate in \\u escape"));
                        } else {
                            hi
                        };
                        match char::from_u32(code) {
                            Some(ch) => out.push(ch),
                            None => return Err(syntax(escape_at, "Invalid \\u escape")),
                        }
                    }
                    _ => return Err(syntax(escape_at, "Invalid escape sequence")),
                }
            }
        }

        fn hex4(&mut self) -> Result<u32, String> {
            let mut code = 0u32;
            for _ in 0..4 {
                let Some(digit) = self.peek().and_then(|c| c.to_digit(16)) else {
                    return self.fail("Invalid \\u escape");
                };
                code = code * 16 + digit;
                self.pos += 1;
            }
            Ok(code)
        }

        fn logical_or(&mut self) -> Result<Expr, String> {
            let mut left = self.logical_and()?;
            loop {
                self.skip_ws();
                if self.peek() == Some('|') && self.peek_at(1) == Some('|') {
                    self.pos += 2;
                    let right = self.logical_and()?;
                    left = Expr::Or(Box::new(left), Box::new(right));
                } else {
                    return Ok(left);
                }
            }
        }

        fn logical_and(&mut self) -> Result<Expr, String> {
            let mut left = self.basic()?;
            loop {
                self.skip_ws();
                if self.peek() == Some('&') && self.peek_at(1) == Some('&') {
                    self.pos += 2;
                    let right = self.basic()?;
                    left = Expr::And(Box::new(left), Box::new(right));
                } else {
                    return Ok(left);
                }
            }
        }

        fn basic(&mut self) -> Result<Expr, String> {
            self.skip_ws();
            if self.eat('!') {
                let inner = self.nested(|p| p.basic())?;
                return Ok(Expr::Not(Box::new(inner)));
            }
            if self.eat('(') {
                let inner = self.nested(|p| p.logical_or())?;
                self.skip_ws();
                self.expect(')')?;
                return Ok(inner);
            }
            let left = self.term()?;
            self.skip_ws();
            if let Some(op) = self.comparison_op() {
                let l = operand_of(left)?;
                let right = self.term()?;
                let r = operand_of(right)?;
                return Ok(Expr::Cmp(l, op, r));
            }
            match left {
                Term::Query(query) => Ok(Expr::Exists(query)),
                Term::LogicalFn(expr) => Ok(expr),
                Term::Lit(_) | Term::ValueFn(_) => {
                    self.fail("Expected a comparison or a filter path in the filter")
                }
            }
        }

        fn comparison_op(&mut self) -> Option<FilterOp> {
            let (op, width) = match (self.peek(), self.peek_at(1)) {
                (Some('='), Some('=')) => (FilterOp::Eq, 2),
                (Some('!'), Some('=')) => (FilterOp::Ne, 2),
                (Some('<'), Some('=')) => (FilterOp::Le, 2),
                (Some('>'), Some('=')) => (FilterOp::Ge, 2),
                (Some('<'), _) => (FilterOp::Lt, 1),
                (Some('>'), _) => (FilterOp::Gt, 1),
                _ => return None,
            };
            self.pos += width;
            Some(op)
        }

        fn term(&mut self) -> Result<Term, String> {
            self.skip_ws();
            match self.peek() {
                Some(c @ ('@' | '$')) => {
                    self.pos += 1;
                    let segs = self.segments()?;
                    Ok(Term::Query(Query {
                        absolute: c == '$',
                        segs,
                    }))
                }
                Some('\'' | '"') => Ok(Term::Lit(Value::String(self.string()?))),
                Some(c) if c == '-' || c.is_ascii_digit() => Ok(Term::Lit(self.number()?)),
                Some(c) if c.is_ascii_alphabetic() => self.word_term(),
                _ => self.fail("Expected a value or a filter path"),
            }
        }

        fn number(&mut self) -> Result<Value, String> {
            let start = self.pos;
            self.eat('-');
            match self.peek() {
                Some('0') => self.pos += 1,
                Some(c) if c.is_ascii_digit() => self.digits(),
                _ => return self.fail("Invalid number"),
            }
            if self.eat('.') {
                if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    return self.fail("Expected digits after '.'");
                }
                self.digits();
            }
            if matches!(self.peek(), Some('e' | 'E')) {
                self.pos += 1;
                if !matches!(self.peek(), Some('+' | '-'))
                    && !self.peek().is_some_and(|c| c.is_ascii_digit())
                {
                    return self.fail("Expected digits in the exponent");
                }
                if !self.eat('+') {
                    self.eat('-');
                }
                if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    return self.fail("Expected digits in the exponent");
                }
                self.digits();
            }
            Ok(Value::Number(self.chars[start..self.pos].iter().collect()))
        }

        fn digits(&mut self) {
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.pos += 1;
            }
        }

        /// `true`, `false`, `null`, or a function call such as `length(...)`.
        fn word_term(&mut self) -> Result<Term, String> {
            let start = self.pos;
            while self
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                self.pos += 1;
            }
            let word: String = self.chars[start..self.pos].iter().collect();
            if self.eat('(') {
                return self.nested(|p| p.function(&word));
            }
            match word.as_str() {
                "true" => Ok(Term::Lit(Value::Bool(true))),
                "false" => Ok(Term::Lit(Value::Bool(false))),
                "null" => Ok(Term::Lit(Value::Null)),
                _ => {
                    self.pos = start;
                    self.fail(&format!("Unknown word '{word}'"))
                }
            }
        }

        /// Function arguments, after the `(`.
        fn function(&mut self, name: &str) -> Result<Term, String> {
            match name {
                "length" => {
                    let arg = self.term()?;
                    self.close_call()?;
                    Ok(Term::ValueFn(Operand::Length(Box::new(operand_of(arg)?))))
                }
                "count" | "value" => {
                    let arg = self.term()?;
                    self.close_call()?;
                    match arg {
                        Term::Query(query) if name == "count" => {
                            Ok(Term::ValueFn(Operand::Count(query)))
                        }
                        Term::Query(query) => Ok(Term::ValueFn(Operand::ValueOf(query))),
                        _ => self.fail(&format!("{name}() needs a filter path such as @.a")),
                    }
                }
                "match" | "search" => {
                    let subject = operand_of(self.term()?)?;
                    self.skip_ws();
                    self.expect(',')?;
                    let pattern_term = self.term()?;
                    if let Term::Lit(Value::String(pattern)) = &pattern_term {
                        if let Err(message) = super::regex::compile(pattern, "") {
                            return self.fail(&format!("Invalid regular expression: {message}"));
                        }
                    }
                    let pattern = operand_of(pattern_term)?;
                    self.close_call()?;
                    Ok(Term::LogicalFn(Expr::Match {
                        subject,
                        pattern,
                        full: name == "match",
                    }))
                }
                _ => self.fail(&format!("Unknown function '{name}'")),
            }
        }

        fn close_call(&mut self) -> Result<(), String> {
            self.skip_ws();
            self.expect(')')
        }
    }

    fn parse_query(src: &str) -> Result<Query, String> {
        // RFC 9535 allows no leading or trailing whitespace around the query.
        let trimmed = src;
        if trimmed.chars().count() > MAX_CHARS {
            return Err(too_long());
        }
        let mut parser = Parser {
            chars: trimmed.chars().collect(),
            pos: 0,
            depth: 0,
        };
        if !parser.eat('$') {
            return parser.fail("A JSONPath must start with $");
        }
        let segs = parser.segments()?;
        if parser.pos < parser.chars.len() {
            return parser.fail("Unexpected character");
        }
        Ok(Query {
            absolute: true,
            segs,
        })
    }

    /// A value a comparison works on. `Nothing` is a query that does not select
    /// exactly one node.
    enum Res<'a> {
        Nothing,
        Node(&'a Value),
        Own(Value),
    }

    impl Res<'_> {
        fn value(&self) -> Option<&Value> {
            match self {
                Res::Nothing => None,
                Res::Node(v) => Some(v),
                Res::Own(v) => Some(v),
            }
        }
    }

    fn descendants(node: &Value) -> Vec<&Value> {
        let mut out = Vec::new();
        let mut stack = vec![node];
        while let Some(value) = stack.pop() {
            out.push(value);
            match value {
                Value::Array(items) => stack.extend(items.iter().rev()),
                Value::Object(entries) => stack.extend(entries.iter().rev().map(|(_, v)| v)),
                _ => {}
            }
        }
        out
    }

    fn select<'a>(
        query: &Query,
        root: &'a Value,
        cur: &'a Value,
    ) -> Result<Vec<&'a Value>, String> {
        let mut nodes: Vec<&'a Value> = vec![if query.absolute { root } else { cur }];
        for seg in &query.segs {
            let mut next = Vec::new();
            for node in nodes {
                match seg {
                    Seg::Child(sels) => {
                        for sel in sels {
                            apply(sel, node, root, &mut next)?;
                        }
                    }
                    Seg::Desc(sels) => {
                        for inner in descendants(node) {
                            for sel in sels {
                                apply(sel, inner, root, &mut next)?;
                            }
                        }
                    }
                }
            }
            nodes = next;
        }
        Ok(nodes)
    }

    fn apply<'a>(
        sel: &Sel,
        node: &'a Value,
        root: &'a Value,
        out: &mut Vec<&'a Value>,
    ) -> Result<(), String> {
        match sel {
            Sel::Name(name) => {
                if let Value::Object(entries) = node {
                    out.extend(
                        entries
                            .iter()
                            .filter(|(key, _)| key == name)
                            .map(|(_, v)| v),
                    );
                }
            }
            Sel::Index(i) => {
                if let Value::Array(items) = node {
                    if let Some(v) = index_in(*i, items.len()).and_then(|x| items.get(x)) {
                        out.push(v);
                    }
                }
            }
            Sel::Wild => match node {
                Value::Array(items) => out.extend(items.iter()),
                Value::Object(entries) => out.extend(entries.iter().map(|(_, v)| v)),
                _ => {}
            },
            Sel::Slice(start, stop, step) => {
                if let Value::Array(items) = node {
                    if let Ok(picked) = slice_indices(items.len(), *start, *stop, *step) {
                        for i in picked {
                            if let Some(v) = items.get(i) {
                                out.push(v);
                            }
                        }
                    }
                }
            }
            Sel::Filter(expr) => {
                let candidates: Vec<&'a Value> = match node {
                    Value::Array(items) => items.iter().collect(),
                    Value::Object(entries) => entries.iter().map(|(_, v)| v).collect(),
                    _ => Vec::new(),
                };
                for item in candidates {
                    if test(expr, root, item)? {
                        out.push(item);
                    }
                }
            }
        }
        Ok(())
    }

    fn operand<'a>(op: &'a Operand, root: &'a Value, cur: &'a Value) -> Result<Res<'a>, String> {
        Ok(match op {
            Operand::Lit(value) => Res::Node(value),
            Operand::Query(query) | Operand::ValueOf(query) => {
                match select(query, root, cur)?.as_slice() {
                    [only] => Res::Node(only),
                    _ => Res::Nothing,
                }
            }
            Operand::Count(query) => {
                Res::Own(Value::Number(select(query, root, cur)?.len().to_string()))
            }
            Operand::Length(inner) => {
                let r = operand(inner, root, cur)?;
                let len = match r.value() {
                    Some(Value::String(s)) => Some(s.chars().count()),
                    Some(Value::Array(items)) => Some(items.len()),
                    Some(Value::Object(entries)) => Some(entries.len()),
                    _ => None,
                };
                match len {
                    Some(n) => Res::Own(Value::Number(n.to_string())),
                    None => Res::Nothing,
                }
            }
        })
    }

    fn order(a: &Value, b: &Value) -> Option<Ordering> {
        match (a, b) {
            (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
            _ => match (number_of(a), number_of(b)) {
                (Some(x), Some(y)) => x.partial_cmp(&y),
                _ => None,
            },
        }
    }

    fn compare(l: &Res<'_>, op: FilterOp, r: &Res<'_>) -> bool {
        match (l.value(), r.value()) {
            (Some(a), Some(b)) => match op {
                FilterOp::Eq => json_equal(a, b),
                FilterOp::Ne => !json_equal(a, b),
                FilterOp::Lt => order(a, b) == Some(Ordering::Less),
                FilterOp::Le => json_equal(a, b) || order(a, b) == Some(Ordering::Less),
                FilterOp::Gt => order(a, b) == Some(Ordering::Greater),
                FilterOp::Ge => json_equal(a, b) || order(a, b) == Some(Ordering::Greater),
            },
            (None, None) => matches!(op, FilterOp::Eq | FilterOp::Le | FilterOp::Ge),
            _ => matches!(op, FilterOp::Ne),
        }
    }

    fn test<'a>(expr: &Expr, root: &'a Value, cur: &'a Value) -> Result<bool, String> {
        Ok(match expr {
            Expr::Or(a, b) => test(a, root, cur)? || test(b, root, cur)?,
            Expr::And(a, b) => test(a, root, cur)? && test(b, root, cur)?,
            Expr::Not(inner) => !test(inner, root, cur)?,
            Expr::Exists(query) => !select(query, root, cur)?.is_empty(),
            Expr::Cmp(l, op, r) => {
                let lv = operand(l, root, cur)?;
                let rv = operand(r, root, cur)?;
                compare(&lv, *op, &rv)
            }
            Expr::Match {
                subject,
                pattern,
                full,
            } => {
                let s = operand(subject, root, cur)?;
                let p = operand(pattern, root, cur)?;
                match (s.value(), p.value()) {
                    (Some(Value::String(text)), Some(Value::String(pat))) => {
                        match regex::compile(pat, "") {
                            Ok(re) => re.is_match(text, *full)?,
                            Err(_) => false,
                        }
                    }
                    _ => false,
                }
            }
        })
    }

    pub(super) fn run(query: &str, input: &Value) -> Result<Value, String> {
        let parsed = parse_query(query)?;
        let nodes = select(&parsed, input, input)?;
        Ok(Value::Array(nodes.into_iter().cloned().collect()))
    }
}

// ---------------------------------------------------------------------------
// Shared index helpers
// ---------------------------------------------------------------------------

/// Index in a list of `len` items; negative counts from the end.
fn index_in(i: i64, len: usize) -> Option<usize> {
    let len = i64::try_from(len).ok()?;
    let idx = if i < 0 { i.checked_add(len)? } else { i };
    (0..len).contains(&idx).then_some(idx as usize)
}

/// Indices picked by `start:stop:step` on a list of `len` items, with the
/// Python/RFC 9535 rules (`step` 0 is an error).
fn slice_indices(
    len: usize,
    start: Option<i64>,
    stop: Option<i64>,
    step: Option<i64>,
) -> Result<Vec<usize>, String> {
    let len = i64::try_from(len).unwrap_or(i64::MAX);
    let step = step.unwrap_or(1);
    if step == 0 {
        return Err("Slice step cannot be 0".to_string());
    }
    let mut out = Vec::new();
    if step > 0 {
        let s = match start {
            None => 0,
            Some(s) if s < 0 => s.saturating_add(len).max(0),
            Some(s) => s.min(len),
        };
        let e = match stop {
            None => len,
            Some(e) if e < 0 => e.saturating_add(len).max(0),
            Some(e) => e.min(len),
        };
        let mut i = s;
        while i < e {
            out.push(i as usize);
            i = i.saturating_add(step);
        }
    } else {
        let s = match start {
            None => len - 1,
            Some(s) if s < 0 => s.saturating_add(len).max(-1),
            Some(s) => s.min(len - 1),
        };
        let e = match stop {
            None => -1,
            Some(e) if e < 0 => e.saturating_add(len).max(-1),
            Some(e) => e.min(len - 1),
        };
        let mut i = s;
        while i > e {
            out.push(i as usize);
            i = i.saturating_add(step);
        }
    }
    Ok(out)
}
/// Query text for the wizard's Filter / Sort / Pick form.
mod wizard {
    use super::*;

    /// Quoted JSON string, used for keys and text literals.
    fn quote_json(text: &str) -> String {
        Value::String(text.to_string()).to_compact()
    }

    /// Single-quoted JSONPath/JMESPath raw string: `\` and `'` are escaped.
    fn single_quote(text: &str) -> String {
        let mut out = String::from("'");
        for c in text.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('\'');
        out
    }

    /// The wizard's value as a bare literal: numbers, `true`, `false`, `null`
    /// stay bare; anything else is a string.
    fn literal_kind(text: &str) -> Option<&str> {
        match text {
            "true" | "false" | "null" => Some(text),
            _ => match parse(text) {
                Ok(Value::Number(spelled)) if spelled == text => Some(text),
                _ => None,
            },
        }
    }

    /// JSON Query path: `.` for the item, `.a.b`, or `.["a b"]` for odd names.
    fn jq_path(path: &str) -> String {
        let mut out = String::new();
        for seg in split_path(path) {
            if is_simple_name(&seg) {
                out.push('.');
                out.push_str(&seg);
            } else {
                if out.is_empty() {
                    out.push('.');
                }
                out.push_str(&format!("[{}]", quote_json(&seg)));
            }
        }
        if out.is_empty() {
            ".".to_string()
        } else {
            out
        }
    }

    fn jq_literal(text: &str) -> String {
        match literal_kind(text) {
            Some(bare) => bare.to_string(),
            None => quote_json(text),
        }
    }

    pub(super) fn jsonquery(wizard: &Wizard) -> String {
        let mut stages = Vec::new();
        if let Some((path, op, value)) = &wizard.filter {
            stages.push(format!(
                "filter({} {} {})",
                jq_path(path),
                op.symbol(),
                jq_literal(value)
            ));
        }
        if let Some((path, descending)) = &wizard.sort {
            let dir = if *descending { "desc" } else { "asc" };
            stages.push(format!("sort({}, \"{dir}\")", jq_path(path)));
        }
        let picks: Vec<String> = wizard
            .pick
            .iter()
            .filter(|path| !path.is_empty())
            .map(|path| jq_path(path))
            .collect();
        if !picks.is_empty() {
            stages.push(format!("pick({})", picks.join(", ")));
        }
        if stages.is_empty() {
            ".".to_string()
        } else {
            stages.join(" | ")
        }
    }

    /// JMESPath path: `@` for the item, `a.b`, or `"a b"` for odd names.
    fn jm_path(path: &str) -> String {
        let segs = split_path(path);
        if segs.is_empty() {
            return "@".to_string();
        }
        segs.iter()
            .map(|seg| {
                if is_simple_name(seg) {
                    seg.clone()
                } else {
                    quote_json(seg)
                }
            })
            .collect::<Vec<String>>()
            .join(".")
    }

    fn jm_literal(text: &str) -> String {
        match literal_kind(text) {
            Some(bare) => format!("`{bare}`"),
            None => single_quote(text),
        }
    }

    pub(super) fn jmespath(wizard: &Wizard) -> String {
        let mut stages = Vec::new();
        if let Some((path, op, value)) = &wizard.filter {
            stages.push(format!(
                "[?{} {} {}]",
                jm_path(path),
                op.symbol(),
                jm_literal(value)
            ));
        }
        if let Some((path, descending)) = &wizard.sort {
            let key = jm_path(path);
            if *descending {
                stages.push(format!("reverse(sort_by(@, &{key}))"));
            } else {
                stages.push(format!("sort_by(@, &{key})"));
            }
        }
        let paths: Vec<Vec<String>> = wizard
            .pick
            .iter()
            .filter(|path| !path.is_empty())
            .map(|path| split_path(path))
            .collect();
        if !paths.is_empty() {
            let names = pick_key_names(&paths);
            let entries: Vec<String> = names
                .iter()
                .zip(wizard.pick.iter().filter(|path| !path.is_empty()))
                .map(|(name, path)| format!("{}: {}", quote_json(name), jm_path(path)))
                .collect();
            stages.push(format!("[*].{{{}}}", entries.join(", ")));
        }
        if stages.is_empty() {
            "@".to_string()
        } else {
            stages.join(" | ")
        }
    }

    /// JSONPath path from the item: `@`, `@.a.b`, or `@['a b']`.
    fn jp_path(path: &str) -> String {
        let mut out = String::from("@");
        for seg in split_path(path) {
            if is_simple_name(&seg) {
                out.push('.');
                out.push_str(&seg);
            } else {
                out.push_str(&format!("[{}]", single_quote(&seg)));
            }
        }
        out
    }

    fn jp_literal(text: &str) -> String {
        match literal_kind(text) {
            Some(bare) => bare.to_string(),
            None => single_quote(text),
        }
    }

    /// JSONPath has no sort or projection in RFC 9535, so only the filter is
    /// written. `sort` and `pick` are ignored.
    pub(super) fn jsonpath(wizard: &Wizard) -> String {
        match &wizard.filter {
            Some((path, op, value)) => format!(
                "$[?({} {} {})]",
                jp_path(path),
                op.symbol(),
                jp_literal(value)
            ),
            None => "$".to_string(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::json_view::parse;

    const JQ: Language = Language::JsonQuery;
    const JM: Language = Language::JmesPath;
    const JP: Language = Language::JsonPath;

    const PEOPLE: &str = r#"[
        {"name":"Ann","age":31,"city":"Oslo","address":{"city":"Oslo","zip":"0150"},"tags":["a","b"]},
        {"name":"Bob","age":25,"city":"Rome","address":{"city":"Rome","zip":"00100"},"tags":["b"]},
        {"name":"Cy","age":40,"city":"Oslo","address":{"city":"Oslo","zip":"0200"},"tags":[]},
        {"name":"Di","age":null,"city":"Paris","address":{"city":"Paris","zip":"75001"},"tags":["c","a"]}
    ]"#;

    fn input(text: &str) -> Value {
        parse(text).unwrap_or_else(|e| panic!("bad fixture {text:?}: {e}"))
    }

    /// Runs a query; returns the compact result, or `ERR: message`.
    fn q(lang: Language, query: &str, text: &str) -> String {
        match run(lang, query, &input(text)) {
            Ok(value) => value.to_compact(),
            Err(message) => format!("ERR: {message}"),
        }
    }

    fn check(lang: Language, query: &str, text: &str, expected: &str) {
        assert_eq!(q(lang, query, text), expected, "{lang:?} {query}");
    }

    fn check_err(lang: Language, query: &str, text: &str, fragment: &str) {
        let got = q(lang, query, text);
        assert!(
            got.starts_with("ERR:") && got.contains(fragment),
            "{lang:?} {query}: expected error containing {fragment:?}, got {got}"
        );
    }

    // ---- JSON Query ------------------------------------------------------

    #[test]
    fn jq_identity_and_paths() {
        check(JQ, ".", r#"{"a":1}"#, r#"{"a":1}"#);
        check(JQ, ".a.b", r#"{"a":{"b":2}}"#, "2");
        check(JQ, ".a.b.c", r#"{"a":1}"#, "null");
    }

    #[test]
    fn jq_bracket_keys_and_indexes() {
        check(JQ, r#".["a b"]"#, r#"{"a b":3}"#, "3");
        check(JQ, ".[1]", "[5,6,7]", "6");
        check(JQ, ".[-1]", "[5,6,7]", "7");
        check(JQ, ".[9]", "[5]", "null");
    }

    #[test]
    fn jq_missing_property_is_null() {
        check(JQ, ".x", "{}", "null");
        check(JQ, ".x", "[1]", "null");
    }

    #[test]
    fn jq_filter_drops_null_comparisons() {
        check(
            JQ,
            "filter(.age > 30) | pick(.name)",
            PEOPLE,
            r#"[{"name":"Ann"},{"name":"Cy"}]"#,
        );
    }

    #[test]
    fn jq_sort_directions_and_nulls() {
        check(
            JQ,
            r#"sort(.age, "desc") | pick(.name)"#,
            PEOPLE,
            r#"[{"name":"Cy"},{"name":"Ann"},{"name":"Bob"},{"name":"Di"}]"#,
        );
        check(
            JQ,
            "sort(.age) | pick(.name)",
            PEOPLE,
            r#"[{"name":"Di"},{"name":"Bob"},{"name":"Ann"},{"name":"Cy"}]"#,
        );
    }

    #[test]
    fn jq_sort_plain_values() {
        check(JQ, "sort()", r#"["b","a","c"]"#, r#"["a","b","c"]"#);
        check(
            JQ,
            r#"sort("desc")"#,
            r#"["b","a","c"]"#,
            r#"["c","b","a"]"#,
        );
        check(
            JQ,
            "sort()",
            r#"[3,null,"x",1,true]"#,
            r#"[null,true,1,3,"x"]"#,
        );
    }

    #[test]
    fn jq_pick_nested_and_collisions() {
        check(
            JQ,
            "pick(.address.city)",
            r#"{"address":{"city":"X"}}"#,
            r#"{"city":"X"}"#,
        );
        check(
            JQ,
            "pick(.a.x, .b.x)",
            r#"{"a":{"x":1},"b":{"x":2}}"#,
            r#"{"a.x":1,"b.x":2}"#,
        );
        check(JQ, "pick(.a)", r#"[{"a":1,"b":2},3]"#, r#"[{"a":1},null]"#);
    }

    #[test]
    fn jq_map_and_map_values() {
        check(JQ, "map(.age)", r#"[{"age":1},{"age":2}]"#, "[1,2]");
        check(
            JQ,
            "mapValues(. * 2)",
            r#"{"a":1,"b":2}"#,
            r#"{"a":2,"b":4}"#,
        );
        check(JQ, "map(. + 1)", r#"{"a":1}"#, r#"{"a":2}"#);
    }

    #[test]
    fn jq_group_and_key_by() {
        check(
            JQ,
            "groupBy(.city) | keys()",
            PEOPLE,
            r#"["Oslo","Rome","Paris"]"#,
        );
        check(
            JQ,
            "keyBy(.name) | keys()",
            PEOPLE,
            r#"["Ann","Bob","Cy","Di"]"#,
        );
        check(JQ, "groupBy(.city) | .Oslo | size()", PEOPLE, "2");
    }

    #[test]
    fn jq_aggregates() {
        check(JQ, "sum(.age)", r#"[{"age":1},{"age":2.5}]"#, "3.5");
        check(JQ, "average()", "[]", "null");
        check(JQ, "average()", "[1,2]", "1.5");
        check(JQ, "max()", "[3,9,2]", "9");
        check(JQ, "min()", r#"["b","a"]"#, r#""a""#);
        check(JQ, "prod()", "[2,3,4]", "24");
        check(JQ, "sum()", "[]", "0");
    }

    #[test]
    fn jq_arithmetic_and_precedence() {
        check(JQ, "1 + 2 * 3", "null", "7");
        check(JQ, "(1 + 2) * 3", "null", "9");
        check(JQ, "2 ^ 3 ^ 2", "null", "512");
        check(JQ, "7 % 3", "null", "1");
        check(JQ, "1 / 4", "null", "0.25");
        check(JQ, "6 / 3", "null", "2");
        check(JQ, "-2 * -3", "null", "6");
        check(JQ, ".a * 2", r#"{"a":1.5}"#, "3");
    }

    #[test]
    fn jq_division_by_zero_is_an_error() {
        check(JQ, "1 / 0", "null", "ERR: Division by zero");
    }

    #[test]
    fn jq_strings_and_comparisons() {
        check(JQ, r#""a" + "b""#, "null", r#""ab""#);
        check(JQ, r#".name == "Ann""#, r#"{"name":"Ann"}"#, "true");
        check(JQ, r#""b" > "a""#, "null", "true");
    }

    #[test]
    fn jq_logic_functions() {
        check(JQ, r#".a > 1 and .b == "x""#, r#"{"a":2,"b":"x"}"#, "true");
        check(JQ, "not(.a > 1)", r#"{"a":2}"#, "false");
        check(
            JQ,
            r#"if(.a > 1, "big", "small")"#,
            r#"{"a":0}"#,
            r#""small""#,
        );
        check(JQ, ".a > 5 or .a < 1", r#"{"a":0}"#, "true");
        check(JQ, "and(true, false)", "null", "false");
        check(JQ, "or(false, 1)", "null", "true");
    }

    #[test]
    fn jq_in_operator() {
        check(JQ, ".a in [1,2,3]", r#"{"a":2}"#, "true");
        check(JQ, ".a not in [1]", r#"{"a":2}"#, "true");
        check(JQ, r#""ell" in "hello""#, "null", "true");
        check(JQ, r#""k" in .o"#, r#"{"o":{"k":1}}"#, "true");
        check(JQ, "in(2, [1,2])", "null", "true");
    }

    #[test]
    fn jq_text_functions() {
        check(
            JQ,
            r#"split(.s, ",") | join("-")"#,
            r#"{"s":"a,b,c"}"#,
            r#""a-b-c""#,
        );
        check(JQ, r#"substring("hello", 1, 3)"#, "null", r#""el""#);
        check(JQ, r#"substring("hello", 3)"#, "null", r#""lo""#);
        check(JQ, "size()", r#""héllo""#, "5");
        check(JQ, "reverse()", r#""abc""#, r#""cba""#);
        check(JQ, "join()", r#"[1,"a",null]"#, r#""1anull""#);
        check(JQ, "join(\", \")", r#"[1,"a",null]"#, r#""1, a, null""#);
    }

    #[test]
    fn jq_regex_functions() {
        check(JQ, r#"regex(.s, "^h.l+o$")"#, r#"{"s":"hello"}"#, "true");
        check(JQ, r#"regex(.s, "A")"#, r#"{"s":"abc"}"#, "false");
        check(JQ, r#"regex(.s, "A", "i")"#, r#"{"s":"abc"}"#, "true");
        check(JQ, r#"regex(.s, "\\d+")"#, r#"{"s":"a1"}"#, "true");
    }

    #[test]
    fn jq_exists_distinguishes_null_from_missing() {
        check(
            JQ,
            "filter(exists(.a))",
            r#"[{"a":null},{"b":1},{"a":1}]"#,
            r#"[{"a":null},{"a":1}]"#,
        );
    }

    #[test]
    fn jq_uniq_flatten_limit_keys() {
        check(JQ, "uniq()", r#"[1,1.0,2,"2"]"#, r#"[1,2,"2"]"#);
        check(JQ, "flatten()", "[[1],2,[3,4]]", "[1,2,3,4]");
        check(JQ, "limit(2)", "[1,2,3]", "[1,2]");
        check(
            JQ,
            "uniqBy(.k) | size()",
            r#"[{"k":1},{"k":1},{"k":2}]"#,
            "2",
        );
        check(JQ, "keys()", "[7,8]", "[0,1]");
    }

    #[test]
    fn jq_object_and_array_literals() {
        check(JQ, r#"{"x": .a, "y": 2}"#, r#"{"a":1}"#, r#"{"x":1,"y":2}"#);
        check(JQ, "[.a, .b]", r#"{"a":1,"b":"x"}"#, r#"[1,"x"]"#);
        check(JQ, r#"object("k", .a)"#, r#"{"a":1}"#, r#"{"k":1}"#);
        check(JQ, "array(.a)", r#"{"a":1}"#, "[1]");
    }

    #[test]
    fn jq_get_pick_and_map_keys() {
        check(JQ, r#"get("a","b")"#, r#"{"a":{"b":7}}"#, "7");
        check(JQ, r#"get("a", 0)"#, r#"{"a":[9]}"#, "9");
        check(JQ, r#"get("x")"#, "{}", "null");
        check(JQ, r#"mapKeys(. + "_x")"#, r#"{"a":1}"#, r#"{"a_x":1}"#);
        check(
            JQ,
            "pick(.name)",
            r#"{"name":"x","z":1}"#,
            r#"{"name":"x"}"#,
        );
    }

    #[test]
    fn jq_numbers_keep_their_spelling() {
        check(JQ, ".n", r#"{"n":1.0}"#, "1.0");
        check(
            JQ,
            ".n",
            r#"{"n":12345678901234567890}"#,
            "12345678901234567890",
        );
        check(JQ, ".", r#"{"n":1e400}"#, r#"{"n":1e400}"#);
    }

    #[test]
    fn jq_reference_semantics() {
        // Truthiness: only null, false and 0 are falsy.
        check(
            JQ,
            "filter(.)",
            r#"["", 0, null, false, true]"#,
            r#"["",true]"#,
        );
        check(JQ, r#"if("", true, false)"#, "null", "true");
        // `+` concatenates when either side is text.
        check(JQ, r#""a" + 2"#, "null", r#""a2""#);
        check(JQ, r#"2 + "a""#, "null", r#""2a""#);
        // Comparisons across kinds are false; same kinds compare.
        check(JQ, r#"gt("3", 2)"#, "null", "false");
        check(JQ, "gt(true, false)", "null", "true");
        check(JQ, r#"lt("3", "20")"#, "null", "false");
        // and()/or() with no arguments give null.
        check(JQ, "and()", "null", "null");
        check(JQ, "or()", "null", "null");
        // Aggregates: non-lists give null; sum of nothing is 0, prod of nothing null.
        check(JQ, "sum()", r#""abc""#, "null");
        check(JQ, "sum()", "[]", "0");
        check(JQ, "prod()", "[]", "null");
        check(JQ, "min()", "[]", "null");
        // split: no separator splits on whitespace; empty separator splits chars.
        check(
            JQ,
            r#"split("  start with  a ")"#,
            "null",
            r#"["start","with","a"]"#,
        );
        check(JQ, r#"split("abc", "")"#, "null", r#"["a","b","c"]"#);
        // substring: start after end is empty; negative start clamps to 0.
        check(JQ, r#"substring("123456", 3, 0)"#, "null", r#""""#);
        check(JQ, r#"substring("123456", -2)"#, "null", r#""123456""#);
        check(JQ, r#"substring("123456", 2, 4)"#, "null", r#""34""#);
        // number(): trimmed decimal text, otherwise null.
        check(JQ, r#"number("  foo  ")"#, "null", "null");
        check(JQ, r#"number("2.4 foo")"#, "null", "null");
        check(JQ, r#"number("1e4")"#, "null", "10000");
        check(JQ, r#"number(" 123 ")"#, "null", "123");
        // keyBy keeps the first item per key.
        check(
            JQ,
            "keyBy(.id)",
            r#"[{"id":1,"n":"a"},{"id":1,"n":"b"}]"#,
            r#"{"1":{"id":1,"n":"a"}}"#,
        );
        check(
            JQ,
            r##"mapObject({"key": ("#" + .key), "value": (.key + .value)})"##,
            r#"{"a":2}"#,
            r##"{"#a":"a2"}"##,
        );
        // match / matchAll / regex with capture groups and names.
        check(
            JQ,
            r#"match("Hello World!", "([A-Z])([a-z]+)")"#,
            "null",
            r#"{"value":"Hello","groups":["H","ello"]}"#,
        );
        check(
            JQ,
            r#"match("Hello World!", "(?<w>world)!", "i")"#,
            "null",
            r#"{"value":"World!","groups":["World"],"namedGroups":{"w":"World"}}"#,
        );
        check(JQ, r#"match("2025-11-05", "[A-z]+")"#, "null", "null");
        check(
            JQ,
            r#"matchAll("Hello World!", "\\b[a-z]+\\b", "i")"#,
            "null",
            r#"[{"value":"Hello"},{"value":"World"}]"#,
        );
        check(
            JQ,
            r#"matchAll("aaa", "a*")"#,
            "null",
            r#"[{"value":"aaa"},{"value":""}]"#,
        );
        check(JQ, r#"regex("Joe", "^[A-z]+$")"#, "null", "true");
    }

    #[test]
    fn jq_conversions() {
        check(JQ, r#"number("12.5")"#, "null", "12.5");
        check(JQ, "string(1)", "null", r#""1""#);
        check(JQ, r#"boolean("")"#, "null", "true");
        check(JQ, r#"number("x")"#, "null", "null");
    }

    #[test]
    fn jq_pipelines_compose() {
        check(
            JQ,
            r#".users | filter(.age > 30) | map(.name)"#,
            r#"{"users":[{"name":"Ann","age":31},{"name":"B","age":2}]}"#,
            r#"["Ann"]"#,
        );
        check(JQ, "size()", r#"{"a":1,"b":2}"#, "2");
    }

    #[test]
    fn jq_errors_are_reported() {
        check_err(JQ, "frobnicate(1)", "null", "Unknown function 'frobnicate'");
        check_err(JQ, ".a |", "{}", "Syntax error at position");
        check_err(JQ, "(((", "null", "Syntax error");
        check_err(JQ, "1 + 'x", "null", "Unexpected character");
        check_err(JQ, r#"abs("x")"#, "null", "needs numbers");
    }

    // ---- JMESPath (spec examples and rules) ------------------------------

    #[test]
    fn jm_fields_and_quoted_identifiers() {
        check(JM, "foo.bar", r#"{"foo":{"bar":"baz"}}"#, r#""baz""#);
        check(JM, r#""foo.bar""#, r#"{"foo.bar":1}"#, "1");
        check(JM, "foo.bar", r#"{"foo":null}"#, "null");
        check(JM, "foo.bar.baz", r#"{"foo":"x"}"#, "null");
    }

    #[test]
    fn jm_index_and_slice() {
        check(JM, "foo[0]", r#"{"foo":[1,2]}"#, "1");
        check(JM, "foo[-1]", r#"{"foo":[1,2]}"#, "2");
        check(JM, "foo[5]", r#"{"foo":[1,2]}"#, "null");
        check(JM, "foo[0:2]", r#"{"foo":[1,2,3]}"#, "[1,2]");
        check(JM, "foo[::-1]", r#"{"foo":[1,2,3]}"#, "[3,2,1]");
        check(JM, "foo[1:]", r#"{"foo":[1,2,3]}"#, "[2,3]");
        check(JM, "foo[::2]", r#"{"foo":[1,2,3]}"#, "[1,3]");
        check(JM, "[0]", "[9]", "9");
        check_err(JM, "foo[0:9:0]", r#"{"foo":[1]}"#, "step cannot be 0");
    }

    #[test]
    fn jm_projections_drop_nulls_and_stop_on_null() {
        check(
            JM,
            "foo[*].name",
            r#"{"foo":[{"name":"a"},{"name":null},{"name":"c"}]}"#,
            r#"["a","c"]"#,
        );
        check(JM, "foo[*]", r#"{"foo":[1,null,2]}"#, "[1,2]");
        check(JM, "foo[*].name", r#"{"foo":null}"#, "null");
        check(JM, "foo[*]", r#"{"foo":{"a":1}}"#, "null");
    }

    #[test]
    fn jm_flatten_projection_spec_example() {
        let doc = r#"{"reservations":[{"instances":[{"state":"running"},{"state":"stopped"}]},{"instances":[{"state":"terminated"}]}]}"#;
        check(
            JM,
            "reservations[].instances[].state",
            doc,
            r#"["running","stopped","terminated"]"#,
        );
        check(
            JM,
            "reservations[*].instances[*].state",
            doc,
            r#"[["running","stopped"],["terminated"]]"#,
        );
        check(JM, "foo[]", r#"{"foo":[[1,2],3,[]]}"#, "[1,2,3]");
    }

    #[test]
    fn jm_value_projection() {
        check(JM, "foo.*", r#"{"foo":{"a":1,"b":2}}"#, "[1,2]");
        check(JM, "*.a", r#"{"x":{"a":1},"y":{"a":2}}"#, "[1,2]");
        check(JM, "foo.*", r#"{"foo":[1]}"#, "null");
    }

    #[test]
    fn jm_filter_projection() {
        check(
            JM,
            "machines[?state=='running'].name",
            r#"{"machines":[{"name":"a","state":"running"},{"name":"b","state":"stopped"},{"name":"c","state":"running"}]}"#,
            r#"["a","c"]"#,
        );
        check(JM, "[?age > `30`].name", PEOPLE, r#"["Ann","Cy"]"#);
        check(JM, "[?name == 'Bob'] | [0].city", PEOPLE, r#""Rome""#);
    }

    #[test]
    fn jm_multiselect_list_and_hash() {
        check(JM, "[a, b]", r#"{"a":1,"b":2}"#, "[1,2]");
        check(JM, "{x: a, y: b}", r#"{"a":1,"b":2}"#, r#"{"x":1,"y":2}"#);
        check(JM, r#"{"a b": a}"#, r#"{"a":1}"#, r#"{"a b":1}"#);
        check(JM, "[a, b]", "null", "null");
    }

    #[test]
    fn jm_pipes_end_projections() {
        check(
            JM,
            "foo[*].name | [0]",
            r#"{"foo":[{"name":"a"},{"name":"b"}]}"#,
            r#""a""#,
        );
        check(JM, "foo | length(@)", r#"{"foo":[1,2,3]}"#, "3");
        check(
            JM,
            "locations[?state == 'WA'].name | sort(@) | {WashingtonCities: join(', ', @)}",
            r#"{"locations":[{"name":"Seattle","state":"WA"},{"name":"New York","state":"NY"},{"name":"Bellevue","state":"WA"},{"name":"Olympia","state":"WA"}]}"#,
            r#"{"WashingtonCities":"Bellevue, Olympia, Seattle"}"#,
        );
    }

    #[test]
    fn jm_null_propagation() {
        check(JM, "a.b.c", r#"{"a":null}"#, "null");
        check(JM, "a[0].b", r#"{"a":null}"#, "null");
    }

    #[test]
    fn jm_logic_and_truthiness() {
        check(JM, "a || b", r#"{"a":false,"b":"x"}"#, r#""x""#);
        check(JM, "a && b", r#"{"a":false,"b":"x"}"#, "false");
        check(JM, "a && b", r#"{"a":1,"b":"x"}"#, r#""x""#);
        check(JM, "!a", r#"{"a":null}"#, "true");
        check(JM, "!a", r#"{"a":0}"#, "false");
        check(JM, "!a", r#"{"a":[]}"#, "true");
    }

    #[test]
    fn jm_comparators() {
        check(JM, "a == b", r#"{"a":1,"b":1.0}"#, "true");
        check(JM, "a == b", r#"{"a":1,"b":"1"}"#, "false");
        check(JM, "a < b", r#"{"a":"x","b":"y"}"#, "null");
        check(JM, "a <= b", r#"{"a":2,"b":2}"#, "true");
        check(JM, "a > b", r#"{"a":2,"b":3}"#, "false");
        check(JM, "a != b", r#"{"a":null,"b":null}"#, "false");
    }

    #[test]
    fn jm_literals_and_raw_strings() {
        check(JM, r#"`{"a": 1}`"#, "null", r#"{"a":1}"#);
        check(JM, "'raw'", "null", r#""raw""#);
        check(JM, r"'it\'s'", "null", r#""it's""#);
        check(JM, r#"`"x"`"#, "null", r#""x""#);
        check(JM, "`[1, 2]`[1]", "null", "2");
    }

    #[test]
    fn jm_current_node_and_expressions() {
        check(JM, "@", "[1]", "[1]");
        check(JM, "@.a", r#"{"a":1}"#, "1");
        check(JM, "[*]", "[1,2]", "[1,2]");
    }

    #[test]
    fn jm_expression_references_sort_and_max() {
        let people = r#"{"people":[{"n":"a","age":3},{"n":"b","age":1},{"n":"c","age":2}]}"#;
        check(JM, "sort_by(people, &age)[*].n", people, r#"["b","c","a"]"#);
        check(JM, "max_by(people, &age).n", people, r#""a""#);
        check(JM, "min_by(people, &age).n", people, r#""b""#);
        check(JM, "max_by(people, &n).n", people, r#""c""#);
        check_err(
            JM,
            "sort_by(@, &age)",
            PEOPLE,
            "needs all numbers or all strings",
        );
    }

    #[test]
    fn jm_length_contains_affixes() {
        check(JM, "length(@)", "[1,2,3]", "3");
        check(JM, "length('abc')", "null", "3");
        check(JM, "length(a)", r#"{"a":{"x":1}}"#, "1");
        check(JM, "contains(a, 'x')", r#"{"a":"xyz"}"#, "true");
        check(JM, "contains(a, `2`)", r#"{"a":[1,2]}"#, "true");
        check(JM, "starts_with(a, 'x')", r#"{"a":"xyz"}"#, "true");
        check(JM, "ends_with(a, 'z')", r#"{"a":"xyz"}"#, "true");
    }

    #[test]
    fn jm_map_reverse_join_keys_values() {
        check(
            JM,
            "map(&age, people)",
            r#"{"people":[{"age":1},{"age":2}]}"#,
            "[1,2]",
        );
        check(JM, "reverse(@)", "[1,2,3]", "[3,2,1]");
        check(JM, "reverse('abc')", "null", r#""cba""#);
        check(
            JM,
            "join(', ', names)",
            r#"{"names":["a","b"]}"#,
            r#""a, b""#,
        );
        check(JM, "keys(@)", r#"{"a":1,"b":2}"#, r#"["a","b"]"#);
        check(JM, "values(@)", r#"{"a":1,"b":2}"#, "[1,2]");
        check_err(JM, "join(',', @)", "[1]", "Invalid argument type for join");
    }

    #[test]
    fn jm_merge_not_null_and_types() {
        check(
            JM,
            "merge(a, b)",
            r#"{"a":{"x":1},"b":{"x":2,"y":3}}"#,
            r#"{"x":2,"y":3}"#,
        );
        check(JM, "merge()", "null", "{}");
        check(JM, "not_null(a, b, c)", r#"{"b":null,"c":3}"#, "3");
        check(JM, "not_null(a)", "{}", "null");
        check(JM, "to_number('12')", "null", "12");
        check(JM, "to_number('x')", "null", "null");
        check(JM, "to_string(`1`)", "null", r#""1""#);
        check(JM, "to_string(`[1]`)", "null", r#""[1]""#);
        check(JM, "to_array(`1`)", "null", "[1]");
        check(JM, "type(`1`)", "null", r#""number""#);
        check(JM, "type(@)", "[]", r#""array""#);
        check(JM, "type(`null`)", "null", r#""null""#);
    }

    #[test]
    fn jm_numeric_functions() {
        check(JM, "abs(`-3`)", "null", "3");
        check(JM, "ceil(`1.2`)", "null", "2");
        check(JM, "floor(`1.8`)", "null", "1");
        check(JM, "avg(@)", "[1,2,3,4]", "2.5");
        check(JM, "sum(@)", "[1.5,2]", "3.5");
        check(JM, "avg(@)", "[]", "null");
        check(JM, "sum(@)", "[]", "0");
    }

    #[test]
    fn jm_sort_min_max() {
        check(JM, "sort(@)", "[3,1,2]", "[1,2,3]");
        check(JM, "sort(@)", r#"["b","a"]"#, r#"["a","b"]"#);
        check(JM, "max(@)", "[3,9,2]", "9");
        check(JM, "min(@)", r#"["b","a"]"#, r#""a""#);
        check(JM, "max(@)", "[]", "null");
        check_err(
            JM,
            "sort(@)",
            r#"[1,"a"]"#,
            "needs all numbers or all strings",
        );
        check_err(
            JM,
            "max(@)",
            r#"[1,"a"]"#,
            "needs all numbers or all strings",
        );
    }

    #[test]
    fn jm_function_errors() {
        check_err(JM, "length(a)", "{}", "Invalid argument type for length");
        check_err(JM, "abs('x')", "null", "Invalid argument type for abs");
        check_err(JM, "keys(@)", "[1]", "Invalid argument type for keys");
        check_err(
            JM,
            "abs(@, @)",
            "null",
            "Invalid number of arguments for abs",
        );
        check_err(JM, "nosuch(@)", "null", "Unknown function 'nosuch'");
    }

    #[test]
    fn jm_syntax_errors() {
        check_err(JM, "foo[?bar", "null", "Syntax error at position");
        check_err(JM, "foo.", "null", "Syntax error at position");
        check_err(JM, "`{bad`", "null", "Literal is not valid JSON");
        check_err(JM, "'unterminated", "null", "Unterminated raw string");
        check_err(JM, "a b", "null", "Unexpected 'b'");
    }

    // ---- JSONPath (RFC 9535) ---------------------------------------------

    #[test]
    fn jp_root_and_children() {
        check(JP, "$", r#"{"a":1}"#, r#"[{"a":1}]"#);
        check(JP, "$.a.b", r#"{"a":{"b":2}}"#, "[2]");
        check(JP, "$.missing", "{}", "[]");
        check(JP, "$['a']", r#"{"a":1}"#, "[1]");
        check(JP, r#"$["a"]"#, r#"{"a":1}"#, "[1]");
        check(JP, "$.a[0]", r#"{"a":[5]}"#, "[5]");
        check(JP, "$[0]", "[7]", "[7]");
    }

    #[test]
    fn jp_union_keeps_selector_order() {
        check(JP, "$[2,0]", "[1,2,3]", "[3,1]");
        check(JP, "$['b','a']", r#"{"a":1,"b":2}"#, "[2,1]");
        check(JP, "$[0,0]", "[1]", "[1,1]");
    }

    #[test]
    fn jp_wildcards() {
        check(JP, "$[*]", "[1,2]", "[1,2]");
        check(JP, "$.*", r#"{"a":1,"b":2}"#, "[1,2]");
        check(JP, "$.a[*]", r#"{"a":[3,4]}"#, "[3,4]");
        check(JP, "$.*", "[]", "[]");
    }

    #[test]
    fn jp_slices() {
        let five = "[0,1,2,3,4]";
        check(JP, "$[1:3]", five, "[1,2]");
        check(JP, "$[::2]", five, "[0,2,4]");
        check(JP, "$[::-1]", five, "[4,3,2,1,0]");
        check(JP, "$[-2:]", five, "[3,4]");
        check(JP, "$[3:0:-1]", five, "[3,2,1]");
        check(JP, "$[0:5:0]", five, "[]");
        check(JP, "$[10:]", five, "[]");
    }

    #[test]
    fn jp_negative_index() {
        check(JP, "$[-1]", "[1,2,3]", "[3]");
        check(JP, "$[-4]", "[1,2,3]", "[]");
    }

    #[test]
    fn jp_descendants_in_document_order() {
        check(
            JP,
            "$..name",
            r#"{"name":"root","kids":[{"name":"a"},{"x":{"name":"b"}}]}"#,
            r#"["root","a","b"]"#,
        );
        check(JP, "$..[0]", "[[1,2],[3]]", "[[1,2],1,3]");
        check(JP, "$..*", r#"{"a":[1]}"#, "[[1],1]");
    }

    #[test]
    fn jp_filter_comparisons_and_logic() {
        check(
            JP,
            "$[?(@.price < 10 && @.cat == 'x')].title",
            r#"[{"price":5,"cat":"x","title":"A"},{"price":5,"cat":"y","title":"B"},{"price":20,"cat":"x","title":"C"}]"#,
            r#"["A"]"#,
        );
        check(
            JP,
            "$[?(@.a > 1 || @.a == 0)]",
            r#"[{"a":0},{"a":1},{"a":2}]"#,
            r#"[{"a":0},{"a":2}]"#,
        );
        check(
            JP,
            "$[?(@.a >= 2)]",
            r#"[{"a":0},{"a":1},{"a":2}]"#,
            r#"[{"a":2}]"#,
        );
        check(
            JP,
            r#"$[?(@.s == "x")]"#,
            r#"[{"s":"x"},{"s":"y"}]"#,
            r#"[{"s":"x"}]"#,
        );
        check(JP, "$[?@.a != 1]", r#"[{"a":1},{"a":2}]"#, r#"[{"a":2}]"#);
    }

    #[test]
    fn jp_existence_and_negation() {
        check(
            JP,
            "$[?@.isbn]",
            r#"[{"isbn":"1"},{"title":"x"}]"#,
            r#"[{"isbn":"1"}]"#,
        );
        check(
            JP,
            "$[?!@.isbn]",
            r#"[{"isbn":"1"},{"title":"x"}]"#,
            r#"[{"title":"x"}]"#,
        );
        check(
            JP,
            "$[?(!(@.a == 1))]",
            r#"[{"a":1},{"a":2}]"#,
            r#"[{"a":2}]"#,
        );
    }

    #[test]
    fn jp_functions_length_count_value() {
        let items = r#"[{"tags":[1,2]},{"tags":[1]}]"#;
        check(JP, "$[?length(@.tags) > 1]", items, r#"[{"tags":[1,2]}]"#);
        check(
            JP,
            "$[?count(@.tags[*]) == 2]",
            items,
            r#"[{"tags":[1,2]}]"#,
        );
        check(
            JP,
            "$[?value(@.a) == 1]",
            r#"[{"a":[1]},{"a":1}]"#,
            r#"[{"a":1}]"#,
        );
        check(
            JP,
            "$[?length(@.s) == 3]",
            r#"[{"s":"abc"},{"s":"ab"}]"#,
            r#"[{"s":"abc"}]"#,
        );
    }

    #[test]
    fn jp_match_and_search() {
        check(
            JP,
            "$[?match(@.n, 'A.*')]",
            r#"[{"n":"Ann"},{"n":"bAn"}]"#,
            r#"[{"n":"Ann"}]"#,
        );
        check(
            JP,
            "$[?search(@.n, 'n$')]",
            r#"[{"n":"Ann"},{"n":"bAn"},{"n":"Bo"}]"#,
            r#"[{"n":"Ann"},{"n":"bAn"}]"#,
        );
        check_err(
            JP,
            "$[?match(@.n, '(')]",
            r#"[{"n":"x"}]"#,
            "Invalid regular expression",
        );
    }

    #[test]
    fn jp_missing_and_null_are_distinct() {
        check(JP, "$.a.b.c", r#"{"a":{}}"#, "[]");
        check(JP, "$[?@.zz == 1]", "[{}]", "[]");
        check(
            JP,
            "$[?@.a == null]",
            r#"[{"a":null},{}]"#,
            r#"[{"a":null}]"#,
        );
        check(
            JP,
            "$[?@.a != null]",
            r#"[{"a":null},{"a":1},{}]"#,
            r#"[{"a":1},{}]"#,
        );
    }

    #[test]
    fn jp_duplicate_keys_both_match() {
        check(JP, "$.a", r#"{"a":1,"a":2}"#, "[1,2]");
    }

    #[test]
    fn jp_string_escapes() {
        check(JP, r"$['a\nb']", r#"{"a\nb":1}"#, "[1]");
        check(JP, r#"$["\u0041"]"#, r#"{"A":2}"#, "[2]");
    }

    #[test]
    fn jp_filter_then_wildcard() {
        check(JP, "$.*[?(@ > 1)]", r#"{"a":[1,2,3]}"#, "[2,3]");
    }

    #[test]
    fn jp_syntax_errors() {
        for query in [
            "$[",
            "$.",
            "a.b",
            "$[?(@.a ==)]",
            "$..[",
            "$[01]",
            "$[-0]",
            "$.a b",
            "$[?length(@.a)]",
            "$[?foo(@)]",
            "$['x",
            "$[1.5]",
        ] {
            assert!(
                run(JP, query, &input("[1]")).is_err(),
                "should fail: {query}"
            );
        }
        check_err(JP, "$[", "[1]", "Syntax error at position");
    }

    // ---- Wizard ----------------------------------------------------------

    #[test]
    fn wizard_jsonquery_roundtrip() {
        let w = Wizard {
            filter: Some(("age".into(), FilterOp::Gt, "30".into())),
            sort: Some(("name".into(), true)),
            pick: vec!["name".into(), "city".into()],
        };
        let text = wizard_query(JQ, &w);
        assert_eq!(
            text,
            r#"filter(.age > 30) | sort(.name, "desc") | pick(.name, .city)"#
        );
        check(
            JQ,
            &text,
            PEOPLE,
            r#"[{"name":"Cy","city":"Oslo"},{"name":"Ann","city":"Oslo"}]"#,
        );
    }

    #[test]
    fn wizard_jmespath_roundtrip() {
        let w = Wizard {
            filter: Some(("age".into(), FilterOp::Gt, "30".into())),
            sort: Some(("name".into(), true)),
            pick: vec!["name".into(), "city".into()],
        };
        let text = wizard_query(JM, &w);
        assert_eq!(
            text,
            r#"[?age > `30`] | reverse(sort_by(@, &name)) | [*].{"name": name, "city": city}"#
        );
        check(
            JM,
            &text,
            PEOPLE,
            r#"[{"name":"Cy","city":"Oslo"},{"name":"Ann","city":"Oslo"}]"#,
        );
    }

    #[test]
    fn wizard_jsonpath_roundtrip() {
        let w = Wizard {
            filter: Some(("age".into(), FilterOp::Gt, "30".into())),
            sort: Some(("name".into(), true)),
            pick: vec!["name".into()],
        };
        let text = wizard_query(JP, &w);
        assert_eq!(text, "$[?(@.age > 30)]");
        check(JP, &format!("{text}.name"), PEOPLE, r#"["Ann","Cy"]"#);
    }

    #[test]
    fn wizard_empty_form_is_identity() {
        let w = Wizard::default();
        let doc = input(PEOPLE);
        for lang in Language::ALL {
            let text = wizard_query(lang, &w);
            assert_eq!(text, lang.default_query(), "{lang:?}");
        }
        assert_eq!(run(JQ, ".", &doc).ok(), Some(doc.clone()));
        assert_eq!(run(JM, "@", &doc).ok(), Some(doc.clone()));
        assert_eq!(run(JP, "$", &doc).ok(), Some(Value::Array(vec![doc])));
    }

    #[test]
    fn wizard_quoting_round_trips() {
        let data = r#"[{"n":"O'Hara","first name":"x"},{"n":"Smith","first name":"y"}]"#;
        let only_ohara = r#"[{"n":"O'Hara","first name":"x"}]"#;
        let only_smith = r#"[{"n":"Smith","first name":"y"}]"#;
        for lang in Language::ALL {
            let by_name = wizard_query(
                lang,
                &Wizard {
                    filter: Some(("n".into(), FilterOp::Eq, "O'Hara".into())),
                    ..Wizard::default()
                },
            );
            assert_eq!(
                q(lang, &by_name, data),
                if lang == JP {
                    format!("[{}]", &only_ohara[1..only_ohara.len() - 1])
                } else {
                    only_ohara.to_string()
                },
                "{lang:?} {by_name}"
            );
            let by_spaced = wizard_query(
                lang,
                &Wizard {
                    filter: Some(("first name".into(), FilterOp::Eq, "y".into())),
                    ..Wizard::default()
                },
            );
            let expected = if lang == JP {
                format!("[{}]", &only_smith[1..only_smith.len() - 1])
            } else {
                only_smith.to_string()
            };
            assert_eq!(q(lang, &by_spaced, data), expected, "{lang:?} {by_spaced}");
        }
    }

    #[test]
    fn wizard_empty_path_means_the_item_itself() {
        let data = "[1,3,2]";
        let filter = Wizard {
            filter: Some((String::new(), FilterOp::Gt, "1".into())),
            ..Wizard::default()
        };
        check(JQ, &wizard_query(JQ, &filter), data, "[3,2]");
        check(JM, &wizard_query(JM, &filter), data, "[3,2]");
        check(JP, &wizard_query(JP, &filter), data, "[3,2]");
        let sort = Wizard {
            sort: Some((String::new(), false)),
            ..Wizard::default()
        };
        check(JQ, &wizard_query(JQ, &sort), data, "[1,2,3]");
        check(JM, &wizard_query(JM, &sort), data, "[1,2,3]");
    }

    #[test]
    fn wizard_literal_kinds() {
        let data = r#"[{"v":2},{"v":3}]"#;
        let le = Wizard {
            filter: Some(("v".into(), FilterOp::Le, "2.5".into())),
            ..Wizard::default()
        };
        check(JQ, &wizard_query(JQ, &le), data, r#"[{"v":2}]"#);
        let ok = Wizard {
            filter: Some(("ok".into(), FilterOp::Eq, "true".into())),
            ..Wizard::default()
        };
        check(
            JQ,
            &wizard_query(JQ, &ok),
            r#"[{"ok":true},{"ok":false}]"#,
            r#"[{"ok":true}]"#,
        );
        let null = Wizard {
            filter: Some(("x".into(), FilterOp::Eq, "null".into())),
            ..Wizard::default()
        };
        check(
            JQ,
            &wizard_query(JQ, &null),
            r#"[{"x":null},{"x":1}]"#,
            r#"[{"x":null}]"#,
        );
        let text = Wizard {
            filter: Some(("s".into(), FilterOp::Eq, "01".into())),
            ..Wizard::default()
        };
        check(
            JQ,
            &wizard_query(JQ, &text),
            r#"[{"s":"01"},{"s":"1"}]"#,
            r#"[{"s":"01"}]"#,
        );
        check(
            JM,
            &wizard_query(JM, &text),
            r#"[{"s":"01"},{"s":"1"}]"#,
            r#"[{"s":"01"}]"#,
        );
        check(
            JP,
            &wizard_query(JP, &text),
            r#"[{"s":"01"},{"s":"1"}]"#,
            r#"[{"s":"01"}]"#,
        );
    }

    #[test]
    fn wizard_fields_lists_paths_of_objects() {
        assert_eq!(
            wizard_fields(&input(PEOPLE)),
            vec!["name", "age", "city", "address.city", "address.zip", "tags"]
        );
    }

    #[test]
    fn wizard_fields_depth_order_and_rejections() {
        assert_eq!(
            wizard_fields(&input(r#"[{"a":{"b":{"c":{"d":1}}}}]"#)),
            vec!["a.b.c"]
        );
        assert_eq!(wizard_fields(&input(r#"[{"x":{}}]"#)), vec!["x"]);
        assert_eq!(
            wizard_fields(&input(r#"[{"a":1,"b":2},{"b":3,"c":4}]"#)),
            vec!["a", "b", "c"]
        );
        assert!(wizard_fields(&input(r#"{"a":1}"#)).is_empty());
        assert!(wizard_fields(&input("[1,{\"a\":1}]")).is_empty());
        assert!(wizard_fields(&input("[]")).is_empty());
    }

    // ---- Languages, regex and robustness ---------------------------------

    #[test]
    fn language_ids_and_labels() {
        for lang in Language::ALL {
            assert_eq!(Language::from_id(lang.id()), Some(lang));
            assert!(!lang.label().is_empty());
        }
        assert_eq!(Language::from_id("nope"), None);
        assert_eq!(
            FilterOp::ALL.map(|op| op.symbol()),
            ["==", "!=", "<", "<=", ">", ">="]
        );
    }

    #[test]
    fn blank_query_is_an_error() {
        for lang in Language::ALL {
            assert!(run(lang, "   ", &input("null")).is_err());
        }
    }

    #[test]
    fn regex_matching_rules() {
        let matches = |pattern: &str, flags: &str, text: &str, full: bool| {
            regex::compile(pattern, flags)
                .expect("pattern compiles")
                .is_match(text, full)
                .expect("within limits")
        };
        assert!(matches("a{2}", "", "aa", true));
        assert!(!matches("a{2}", "", "a", true));
        assert!(matches("^a.c$", "", "abc", true));
        assert!(!matches("^a.c$", "", "a\nc", true));
        assert!(matches("[a-c]+", "", "abcab", true));
        assert!(matches("[^a-c]", "", "d", true));
        assert!(matches("\\d+", "", "123", true));
        assert!(matches("\\D", "", "a", true));
        assert!(matches("cat|dog", "", "dog", true));
        assert!(matches("(?:ab)+", "", "ababab", true));
        assert!(matches("a+?", "", "aaa", true));
        assert!(matches("x*", "", "", true));
        assert!(matches("\\bcat\\b", "", "a cat!", false));
        assert!(!matches("\\bcat\\b", "", "concat", false));
        assert!(matches("abc", "i", "ABC", true));
        assert!(matches("^b$", "m", "a\nb", false));
        assert!(!matches("^b$", "", "a\nb", false));
        assert!(matches("a.b", "s", "a\nb", true));
    }

    #[test]
    fn regex_rejects_bad_patterns() {
        for (pattern, flags) in [
            ("(", ""),
            ("*a", ""),
            ("a{3,1}", ""),
            ("\\q", ""),
            ("[z-a]", ""),
            ("a)", ""),
            ("a", "x"),
        ] {
            assert!(regex::compile(pattern, flags).is_err(), "{pattern} {flags}");
        }
    }

    #[test]
    fn regex_long_input_does_not_overflow_the_stack() {
        let text = "ab".repeat(5000);
        let any = regex::compile(".*", "").map(|re| re.is_match(&text, true));
        assert_eq!(any, Ok(Ok(true)));
        // Group repetition on a long text may hit the backtracking limit; it
        // must then report an error, never a wrong answer or a crash.
        let grouped = regex::compile("(a|b)*", "").map(|re| re.is_match(&text, true));
        assert!(matches!(grouped, Ok(Ok(true)) | Ok(Err(_))));
    }

    #[test]
    fn garbage_inputs_never_panic() {
        let garbage = [
            "(((((",
            "[?",
            "$..[",
            "$[?(@.",
            "[[[[",
            "'",
            "`",
            "\"",
            "\\",
            "&",
            "@@@",
            "|||",
            "...",
            "$[::0]",
            "$[9999999999999999999]",
            "`{`",
            "filter(",
            "sort(.a, \"x\")",
            "pick(1)",
            "get({})",
            "$[?match(@, '[')]",
            "abs(`99999999999999999999999`)",
            "1e400 + 1",
            "9999999999999999999999999 * 9999999999999999999999999 ^ 5",
            "$..",
            "@[?",
            "[*][*][*]",
            "a[0:99999999999999999999]",
            "$[?@.a=='",
            "{\"a\"",
            "\u{0}",
            "é[?",
            "$['\\u",
            "$[?(@ == 1) && ]",
            "\n\n\t",
            "[1:2:3:4]",
            "$[?!]",
        ];
        let docs = [PEOPLE, "null", "[]", "{}", "[1,\"a\",null,[1],{\"a\":1}]"];
        for query in garbage {
            for doc in docs {
                let value = input(doc);
                for lang in Language::ALL {
                    let _ = run(lang, query, &value);
                }
            }
        }
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        assert!(run(JQ, &"(".repeat(5000), &input("null")).is_err());
        assert!(run(JQ, &"[".repeat(5000), &input("null")).is_err());
        assert!(run(JQ, &format!("{}1", "-".repeat(5000)), &input("null")).is_err());
        assert!(run(JM, &"(".repeat(5000), &input("null")).is_err());
        assert!(run(JM, &format!("{}a", "!".repeat(5000)), &input("null")).is_err());
        assert!(run(JM, &"[".repeat(5000), &input("null")).is_err());
        assert!(run(JP, &format!("$[?{}", "(".repeat(5000)), &input("[1]")).is_err());
        assert!(run(JP, &format!("$[?{}", "!".repeat(5000)), &input("[1]")).is_err());
    }

    #[test]
    fn nesting_limit_is_reached_without_overflow() {
        let depth = 63;
        assert_eq!(
            q(
                JQ,
                &format!("{}1{}", "(".repeat(depth), ")".repeat(depth)),
                "null"
            ),
            "1"
        );
        let deep = 200;
        assert!(q(
            JQ,
            &format!("{}1{}", "(".repeat(deep), ")".repeat(deep)),
            "null"
        )
        .starts_with("ERR:"));
        assert_eq!(
            q(
                JM,
                &format!("{}a{}", "[".repeat(depth), "]".repeat(depth)),
                "null"
            ),
            "null"
        );
        assert!(q(
            JM,
            &format!("{}a{}", "[".repeat(deep), "]".repeat(deep)),
            "null"
        )
        .starts_with("ERR:"));
        assert!(q(
            JP,
            &format!("$[?{}@.a == 1{}]", "(".repeat(deep), ")".repeat(deep)),
            "[1]"
        )
        .starts_with("ERR:"));
    }

    #[test]
    fn long_chains_stay_within_limits() {
        // Left-deep trees are evaluated recursively, so their depth must stay
        // within what the test thread's stack can hold.
        let pipes = vec!["."; 250].join(" | ");
        assert_eq!(q(JQ, &pipes, r#"{"a":1}"#), r#"{"a":1}"#);
        let sums = format!("1{}", " + 1".repeat(290));
        assert_eq!(q(JQ, &sums, "null"), "291");
        let subs = format!("a{}", ".a".repeat(290));
        assert_eq!(q(JM, &subs, "null"), "null");
        let ands = format!("$[?@.a{}]", " && @.a".repeat(150));
        assert_eq!(q(JP, &ands, r#"[{"a":1}]"#), r#"[{"a":1}]"#);
        assert_eq!(q(JQ, &".a ".repeat(2000), "{}"), "ERR: Query is too long");
    }

    #[test]
    fn conformance_regressions_jmespath() {
        check(JM, "foo.[*]", r#"{"foo":{"a":1}}"#, "null");
        check_err(JM, "*.[0]", r#"{"type":"object"}"#, "Syntax error");
        check_err(JM, "foo[ ?bar==`\"baz\"`]", "{}", "Syntax error");
        check_err(JM, "foo[*].`\"literal\"`", "{}", "Syntax error");
        check(JM, r"'\\'", "null", r#""\\\\""#);
        check(
            JM,
            "reservations[].instances[?bar==`1`][]",
            r#"{"reservations":[{"instances":[{"foo":1,"bar":2},{"foo":2,"bar":1}]}]}"#,
            r#"[{"foo":2,"bar":1}]"#,
        );
    }

    #[test]
    fn conformance_regressions_jsonpath() {
        check(JP, "$ ['a']", r#"{"a":1}"#, "[1]");
        check(JP, "$ .a", r#"{"a":1}"#, "[1]");
        check(JP, "$[1 :5:2]", "[0,1,2,3,4,5,6]", "[1,3]");
        check_err(JP, " $", "[1]", "Syntax error");
        check_err(JP, "$ ", "[1]", "Syntax error");
        check_err(JP, "$[9007199254740992]", "[1]", "out of range");
        check(JP, "$[9007199254740991]", "[1]", "[]");
        check_err(JP, r#"$["\'"]"#, "{}", "Invalid escape");
        check_err(JP, "$[?@[0, 0]==42]", "[1]", "several values");
        check_err(JP, "$[?length(@.*)<3]", "[1]", "several values");
        check_err(JP, "$[?@.a==1e+-1]", "[1]", "Expected digits");
    }

    #[test]
    fn random_queries_never_panic() {
        // A small linear congruential generator keeps the test dependency-free.
        let alphabet: Vec<char> = "$@.[]()?!=<>&|,:'\"`*-+/%^ abcxyz019{}\\filter|pick(sort"
            .chars()
            .collect();
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let docs = [input(PEOPLE), input("[1,2,3]"), input("null")];
        for _ in 0..4000 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let len = (seed >> 33) as usize % 40;
            let mut query = String::new();
            for _ in 0..len {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                query.push(alphabet[(seed >> 33) as usize % alphabet.len()]);
            }
            for lang in Language::ALL {
                for doc in &docs {
                    let _ = run(lang, &query, doc);
                }
            }
        }
    }
}
