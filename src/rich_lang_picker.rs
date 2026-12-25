//! Code block language picker model, ranking, and opening-fence edit builder
//! for the rich (WYSIWYG) markdown editor.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::highlight;
use crate::rich_model::{self, LineKind};
use crate::rich_ops::{self, Edit};

/// An entry offered in the rich editor's code-block language picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LangEntry {
    /// Human-readable display name (e.g., `"Rust"`, `"Plain text"`).
    pub name: String,
    /// Fence info-string token written after ```` ``` ```` (empty for Plain text).
    pub fence: String,
    /// Space-separated lowercase search keywords (extensions, aliases, fence id).
    pub keys: String,
}

/// Label shown on a collapsed code fence's language badge.
pub fn badge_label(lang: &str) -> &str {
    if lang.is_empty() {
        "Plain text"
    } else {
        lang
    }
}

fn fallback_display_name(id: &str) -> &'static str {
    match id {
        "typescript" => "TypeScript",
        "jsx" => "JSX",
        "tsx" => "TSX",
        "toml" => "TOML",
        "dockerfile" => "Dockerfile",
        "swift" => "Swift",
        "kotlin" => "Kotlin",
        "javascript" => "JavaScript",
        "json" => "JSON",
        "html" => "HTML",
        "css" => "CSS",
        "yaml" => "YAML",
        "xml" => "XML",
        "sql" => "SQL",
        "cpp" => "C++",
        "csharp" => "C#",
        "php" => "PHP",
        _ => "",
    }
}

fn join_keys<'a>(parts: impl Iterator<Item = &'a str>) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for part in parts {
        let lower = part.trim().to_ascii_lowercase();
        if !lower.is_empty() && seen.insert(lower.clone()) {
            out.push(lower);
        }
    }
    out.join(" ")
}

/// Builds the full list of selectable languages from `syntect`'s `SyntaxSet`
/// (mapped to the fence tokens `highlight::language_for_fence` accepts), plus
/// any built-in highlighter fallback languages, the enabled widget languages
/// (`mermaid`, `math`, `chart`), and `"Plain text"`.
pub fn entries(charts: bool, mermaid: bool, katex: bool) -> Vec<LangEntry> {
    let set = highlight::syntax_set();
    let specs: HashMap<&'static str, (&'static [&'static str], &'static [&'static str])> =
        highlight::lang_specs()
            .map(|(id, fences, exts)| (id, (fences, exts)))
            .collect();

    let mut seen_fences: HashSet<&'static str> = HashSet::new();
    let mut items: Vec<LangEntry> = Vec::new();

    let push_syntax = |id: &'static str,
                       name: &str,
                       syn_exts: &[String],
                       seen: &mut HashSet<&'static str>,
                       out: &mut Vec<LangEntry>| {
        if !seen.insert(id) {
            return;
        }
        let (fences, exts) = specs.get(id).copied().unwrap_or((&[], &[]));
        let keys = join_keys(
            std::iter::once(id)
                .chain(fences.iter().copied())
                .chain(exts.iter().copied())
                .chain(syn_exts.iter().map(String::as_str)),
        );
        out.push(LangEntry {
            name: name.to_string(),
            fence: id.to_string(),
            keys,
        });
    };

    // Pass 1: syntaxes whose name resolves directly via `language_for_fence`.
    for syn in set.syntaxes() {
        if syn.name.eq_ignore_ascii_case("Plain Text") {
            continue;
        }
        if let Some(id) = highlight::language_for_fence(&syn.name) {
            push_syntax(
                id,
                &syn.name,
                &syn.file_extensions,
                &mut seen_fences,
                &mut items,
            );
        }
    }

    // Pass 2: syntaxes whose extensions resolve via `language_for_fence`
    // (e.g., "Bourne Again Shell (bash)" -> "shell", "Java Properties" -> "properties").
    for syn in set.syntaxes() {
        if syn.name.eq_ignore_ascii_case("Plain Text")
            || highlight::language_for_fence(&syn.name).is_some()
        {
            continue;
        }
        if let Some(id) = syn
            .file_extensions
            .iter()
            .find_map(|ext| highlight::language_for_fence(ext))
        {
            push_syntax(
                id,
                &syn.name,
                &syn.file_extensions,
                &mut seen_fences,
                &mut items,
            );
        }
    }

    // Pass 3: built-in highlighter languages without a same-named grammar in the
    // default SyntaxSet (e.g., TypeScript, TOML, Swift, Kotlin, Dockerfile).
    for (id, fences, exts) in highlight::lang_specs() {
        if seen_fences.contains(id) {
            continue;
        }
        let display = fallback_display_name(id);
        let name = if display.is_empty() {
            let mut chars = id.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        } else {
            display.to_string()
        };
        push_syntax(id, &name, &[], &mut seen_fences, &mut items);
        let _ = (fences, exts);
    }

    // Enabled widget languages (matching `rich_blocks::widget_span`).
    if mermaid {
        items.push(LangEntry {
            name: "Mermaid".to_string(),
            fence: "mermaid".to_string(),
            keys: "mermaid diagram flowchart graph sequence".to_string(),
        });
    }
    if katex {
        items.push(LangEntry {
            name: "Math (LaTeX)".to_string(),
            fence: "math".to_string(),
            keys: "math latex katex tex equation formula".to_string(),
        });
    }
    if charts {
        items.push(LangEntry {
            name: "Chart".to_string(),
            fence: "chart".to_string(),
            keys: "chart chartjs graph bar line pie data".to_string(),
        });
    }

    items.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });

    let mut all = Vec::with_capacity(items.len() + 1);
    all.push(LangEntry {
        name: "Plain text".to_string(),
        fence: String::new(),
        keys: "plain text none".to_string(),
    });
    all.extend(items);
    all
}

/// Indices into `entries` matching `query`, ranked best-first. An empty query
/// returns all entries in order. Every whitespace-separated term must match.
pub fn rank_langs(entries: &[LangEntry], query: &str) -> Vec<usize> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() {
        return (0..entries.len()).collect();
    }
    let mut scored: Vec<(u8, usize)> = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let name = entry.name.to_lowercase();
        let fence = entry.fence.to_lowercase();
        let keys = entry.keys.to_lowercase();
        let mut worst = 0u8;
        let mut all = true;
        for term in &terms {
            match term_score(&name, &fence, &keys, term) {
                Some(score) => worst = worst.max(score),
                None => {
                    all = false;
                    break;
                }
            }
        }
        if all {
            scored.push((worst, i));
        }
    }
    scored.sort();
    scored.into_iter().map(|(_, i)| i).collect()
}

fn term_score(name: &str, fence: &str, keys: &str, term: &str) -> Option<u8> {
    let word_starts = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .any(|w| !w.is_empty() && w.starts_with(term))
    };
    if name == term || fence == term || keys.split_whitespace().any(|k| k == term) {
        Some(0)
    } else if name.starts_with(term) || fence.starts_with(term) {
        Some(1)
    } else if word_starts(name) {
        Some(2)
    } else if word_starts(keys) {
        Some(3)
    } else if name.contains(term) || fence.contains(term) || keys.contains(term) {
        Some(4)
    } else {
        None
    }
}

/// Locates an opening fence run on `line`, returning `(fence_char, run_len, fence_end_rel)`.
fn find_fence_start(line: &str) -> Option<(u8, usize, usize)> {
    let b = line.as_bytes();
    let mut p = 0;
    loop {
        while p < b.len() && (b[p] == b' ' || b[p] == b'\t') {
            p += 1;
        }
        if p < b.len() && b[p] == b'>' {
            p += 1;
            if p < b.len() && b[p] == b' ' {
                p += 1;
            }
            continue;
        }
        let is_bullet = p < b.len()
            && matches!(b[p], b'-' | b'*' | b'+')
            && (p + 1 == b.len() || b[p + 1] == b' ' || b[p + 1] == b'\t');
        if is_bullet {
            p += 1;
            while p < b.len() && (b[p] == b' ' || b[p] == b'\t') {
                p += 1;
            }
            if p + 3 <= b.len()
                && b[p] == b'['
                && matches!(b[p + 1], b' ' | b'x' | b'X')
                && b[p + 2] == b']'
                && (p + 3 == b.len() || b[p + 3] == b' ' || b[p + 3] == b'\t')
            {
                p += 3;
            }
            continue;
        }
        if p < b.len() && b[p].is_ascii_digit() {
            let mut q = p;
            while q < b.len() && b[q].is_ascii_digit() && q - p < 9 {
                q += 1;
            }
            if q < b.len()
                && matches!(b[q], b'.' | b')')
                && (q + 1 == b.len() || b[q + 1] == b' ' || b[q + 1] == b'\t')
            {
                p = q + 1;
                while p < b.len() && (b[p] == b' ' || b[p] == b'\t') {
                    p += 1;
                }
                if p + 3 <= b.len()
                    && b[p] == b'['
                    && matches!(b[p + 1], b' ' | b'x' | b'X')
                    && b[p + 2] == b']'
                    && (p + 3 == b.len() || b[p + 3] == b' ' || b[p + 3] == b'\t')
                {
                    p += 3;
                }
                continue;
            }
        }
        break;
    }
    if p >= b.len() || (b[p] != b'`' && b[p] != b'~') {
        return None;
    }
    let ch = b[p];
    let mut q = p;
    while q < b.len() && b[q] == ch {
        q += 1;
    }
    if q - p < 3 {
        return None;
    }
    if ch == b'`' && line[q..].contains('`') {
        return None;
    }
    Some((ch, q - p, q))
}

/// Rewrites ONLY the language token of the opening fence line at
/// `fence_line_offset`, preserving fence character/length, leading indentation
/// and container markers, and any attributes/text separated by whitespace after
/// the language word.
pub fn set_fence_lang(text: &str, fence_line_offset: usize, lang: &str) -> Option<Edit> {
    if fence_line_offset > text.len() || !text.is_char_boundary(fence_line_offset) {
        return None;
    }
    if lang.contains('\n') || lang.contains('\r') {
        return None;
    }
    let (ls, le) = rich_ops::line_bounds(text, fence_line_offset);
    let raw_line = &text[ls..le];
    let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let (fence_ch, _fence_len, fence_end) = find_fence_start(line)?;

    // Reject closing fences and code lines inside a longer outer fence.
    let model = rich_model::parse(text);
    let line_idx = model.line_index_at(ls);
    if let Some(parsed) = model.lines.get(line_idx) {
        if matches!(
            parsed.kind,
            LineKind::FenceClose | LineKind::CodeLine | LineKind::IndentedCode
        ) {
            return None;
        }
    }

    let new_lang = lang.trim();
    if fence_ch == b'`' && new_lang.contains('`') {
        return None;
    }

    let after_fence = &line[fence_end..];
    let ws_len = after_fence
        .char_indices()
        .find(|&(_, c)| c != ' ' && c != '\t')
        .map_or(after_fence.len(), |(i, _)| i);
    let after_ws = &after_fence[ws_len..];
    let word_len = after_ws
        .char_indices()
        .find(|&(_, c)| c == ' ' || c == '\t')
        .map_or(after_ws.len(), |(i, _)| i);
    let rest = &after_ws[word_len..];

    let line_end = ls + line.len();
    let (range, insert) = if new_lang.is_empty() {
        if rest.trim().is_empty() {
            (ls + fence_end..line_end, String::new())
        } else {
            (
                ls + fence_end..ls + fence_end + ws_len + word_len,
                String::new(),
            )
        }
    } else if word_len == 0 {
        (ls + fence_end..line_end, new_lang.to_string())
    } else {
        let word_start = ls + fence_end + ws_len;
        (word_start..word_start + word_len, new_lang.to_string())
    };

    let caret = range.start + insert.len();
    Some(Edit {
        range,
        insert,
        selection: caret..caret,
    })
}

/// Shifts `sel` across an applied `edit` so a caret outside `edit.range` stays
/// on the same character in the document.
pub fn shift_selection(sel: Range<usize>, edit: &Edit) -> Range<usize> {
    let delta = edit.insert.len() as isize - edit.range.len() as isize;
    let shift = |pos: usize| -> usize {
        if pos >= edit.range.end {
            (pos as isize + delta).max(0) as usize
        } else if pos > edit.range.start {
            edit.range.start + edit.insert.len()
        } else {
            pos
        }
    };
    shift(sel.start)..shift(sel.end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_blocks;

    #[test]
    fn entries_include_plain_syntect_and_enabled_widgets() {
        let all = entries(true, true, true);
        assert_eq!(all[0].name, "Plain text");
        assert_eq!(all[0].fence, "");

        assert!(all.iter().any(|e| e.fence == "rust" && e.name == "Rust"));
        assert!(all
            .iter()
            .any(|e| e.fence == "python" && e.name == "Python"));
        assert!(all
            .iter()
            .any(|e| e.fence == "typescript" && e.name == "TypeScript"));
        assert!(all.iter().any(|e| e.fence == "mermaid"));
        assert!(all.iter().any(|e| e.fence == "math"));
        assert!(all.iter().any(|e| e.fence == "chart"));

        // Every non-empty, non-widget entry resolves via `language_for_fence`.
        for e in &all {
            if !e.fence.is_empty() && !matches!(e.fence.as_str(), "mermaid" | "math" | "chart") {
                assert!(
                    highlight::language_for_fence(&e.fence).is_some(),
                    "fence {:?} not accepted by highlighter",
                    e.fence
                );
            }
        }
    }

    #[test]
    fn entries_respect_widget_extension_toggles() {
        let none = entries(false, false, false);
        assert!(!none.iter().any(|e| e.fence == "mermaid"));
        assert!(!none.iter().any(|e| e.fence == "math"));
        assert!(!none.iter().any(|e| e.fence == "chart"));

        let only_mermaid = entries(false, true, false);
        assert!(only_mermaid.iter().any(|e| e.fence == "mermaid"));
        assert!(!only_mermaid.iter().any(|e| e.fence == "math"));
        assert!(!only_mermaid.iter().any(|e| e.fence == "chart"));

        let only_math = entries(false, false, true);
        assert!(!only_math.iter().any(|e| e.fence == "mermaid"));
        assert!(only_math.iter().any(|e| e.fence == "math"));
        assert!(!only_math.iter().any(|e| e.fence == "chart"));

        let only_chart = entries(true, false, false);
        assert!(!only_chart.iter().any(|e| e.fence == "mermaid"));
        assert!(!only_chart.iter().any(|e| e.fence == "math"));
        assert!(only_chart.iter().any(|e| e.fence == "chart"));
    }

    #[test]
    fn rank_langs_matches_names_extensions_and_aliases() {
        let list = entries(true, true, true);
        let top = |q: &str| -> Vec<String> {
            rank_langs(&list, q)
                .into_iter()
                .take(5)
                .map(|i| list[i].fence.clone())
                .collect()
        };

        assert_eq!(rank_langs(&list, "").len(), list.len());
        assert_eq!(top("rust").first().map(String::as_str), Some("rust"));
        assert_eq!(top("rs").first().map(String::as_str), Some("rust"));
        assert_eq!(top("py").first().map(String::as_str), Some("python"));
        assert_eq!(top("ts").first().map(String::as_str), Some("typescript"));
        assert_eq!(top("bash").first().map(String::as_str), Some("shell"));
        assert_eq!(top("yml").first().map(String::as_str), Some("yaml"));
        assert_eq!(top("latex").first().map(String::as_str), Some("math"));
        assert_eq!(top("mermaid").first().map(String::as_str), Some("mermaid"));
        assert_eq!(top("chart").first().map(String::as_str), Some("chart"));
        assert_eq!(top("plain").first().map(String::as_str), Some(""));
        assert!(rank_langs(&list, "no_such_language_xyz").is_empty());
    }

    #[test]
    fn set_fence_lang_handles_standard_and_empty_fences() {
        let src = "```\nlet x = 1;\n```";
        let ed = set_fence_lang(src, 0, "rust").unwrap();
        assert_eq!(ed.apply(src), "```rust\nlet x = 1;\n```");

        let src = "```rust\nlet x = 1;\n```";
        let ed = set_fence_lang(src, 0, "python").unwrap();
        assert_eq!(ed.apply(src), "```python\nlet x = 1;\n```");

        let ed = set_fence_lang(src, 0, "").unwrap();
        assert_eq!(ed.apply(src), "```\nlet x = 1;\n```");
    }

    #[test]
    fn set_fence_lang_preserves_tilde_and_longer_fences() {
        let src = "~~~python\nprint(1)\n~~~";
        assert_eq!(
            set_fence_lang(src, 0, "rust").unwrap().apply(src),
            "~~~rust\nprint(1)\n~~~"
        );
        assert_eq!(
            set_fence_lang(src, 0, "").unwrap().apply(src),
            "~~~\nprint(1)\n~~~"
        );

        let longer = "````\ncode\n````";
        assert_eq!(
            set_fence_lang(longer, 0, "json").unwrap().apply(longer),
            "````json\ncode\n````"
        );
    }

    #[test]
    fn set_fence_lang_preserves_existing_attributes() {
        let src = "```rust title=\"main.rs\" {1-3}\nfn main() {}\n```";
        assert_eq!(
            set_fence_lang(src, 0, "python").unwrap().apply(src),
            "```python title=\"main.rs\" {1-3}\nfn main() {}\n```"
        );
        assert_eq!(
            set_fence_lang(src, 0, "").unwrap().apply(src),
            "``` title=\"main.rs\" {1-3}\nfn main() {}\n```"
        );

        let spaced = "```  js  linenos=true\nconsole.log(1)\n```";
        assert_eq!(
            set_fence_lang(spaced, 0, "typescript")
                .unwrap()
                .apply(spaced),
            "```  typescript  linenos=true\nconsole.log(1)\n```"
        );
    }

    #[test]
    fn set_fence_lang_preserves_indentation_in_lists_and_quotes() {
        let quoted = "> ```rust\n> fn a() {}\n> ```";
        assert_eq!(
            set_fence_lang(quoted, 2, "go").unwrap().apply(quoted),
            "> ```go\n> fn a() {}\n> ```"
        );

        let in_list = "- item\n\n  ```python\n  x = 1\n  ```";
        let offset = in_list.find("```python").unwrap();
        assert_eq!(
            set_fence_lang(in_list, offset, "rust")
                .unwrap()
                .apply(in_list),
            "- item\n\n  ```rust\n  x = 1\n  ```"
        );

        let deep_in_list = "- item\n\n    ```\n    x = 1\n    ```";
        let offset = deep_in_list.find("```").unwrap();
        assert_eq!(
            set_fence_lang(deep_in_list, offset, "yaml")
                .unwrap()
                .apply(deep_in_list),
            "- item\n\n    ```yaml\n    x = 1\n    ```"
        );

        let on_item_line = "- ```js\n  a\n  ```";
        assert_eq!(
            set_fence_lang(on_item_line, 0, "ts")
                .unwrap()
                .apply(on_item_line),
            "- ```ts\n  a\n  ```"
        );
    }

    #[test]
    fn set_fence_lang_rejects_closing_fence_and_inner_code_lines() {
        let src = "~~~~rust\n```js\n~~~~";
        let inner = src.find("```js").unwrap();
        let close = src.rfind("~~~~").unwrap();
        assert!(set_fence_lang(src, inner, "python").is_none());
        assert!(set_fence_lang(src, close, "python").is_none());
        assert!(set_fence_lang("plain text", 0, "rust").is_none());
        assert!(set_fence_lang("```rust\nx\n```", 0, "a`b").is_none());
    }

    #[test]
    fn shift_selection_keeps_caret_outside_code_block() {
        let src = "hello\n\n```rust\nfn x() {}\n```\n\nworld";
        let fence = src.find("```rust").unwrap();
        let edit = set_fence_lang(src, fence, "python").unwrap();
        // Caret before code block stays put.
        assert_eq!(shift_selection(2..2, &edit), 2..2);
        // Caret after code block shifts by +2 ("python" - "rust").
        let w = src.find("world").unwrap();
        assert_eq!(shift_selection(w..w, &edit), w + 2..w + 2);
        // Also ensure rich_blocks toggle helper stays linked.
        let _ = rich_blocks::is_mermaid_enabled();
    }
}
