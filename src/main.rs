//! Zyplus for the desktop: the workspace shell around the editor.
//!
//! One root entity holds the project tree, the open folders, the tabs and which
//! one is active. Each tab owns an `Editor` (or viewer) entity, so switching
//! tabs is a swap and typing never re-reads the file.
//!
//! Includes session restore, ten theme palettes, find/replace, rich (WYSIWYG)
//! and plain markdown views, CSV, JSON and chart views, Mermaid diagrams
//! (`mermaid.rs`), LaTeX math (`math.rs`), PDF export (`export_pdf`, using system
//! fonts), update check and install (`updater`), context menus,
//! settings, autosave and keyboard shortcuts.

// A release build on Windows is a GUI app: without this the .exe opens a console
// window behind the editor.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
// UI code passes many layout inputs and builds nested element/callback types;
// splitting them into aliases or parameter structs would not make it clearer.
// Index loops in the table and chart maths read the same column across several
// parallel arrays.
#![allow(
    clippy::type_complexity,
    clippy::too_many_arguments,
    clippy::needless_range_loop
)]

mod anim;
// cocoa is deprecated in favour of objc2; migrate these call sites together.
#[allow(deprecated)]
mod app_icon;
mod chart;
// cocoa is deprecated in favour of objc2; migrate these call sites together.
#[allow(deprecated)]
mod clipboard_html;
mod csv_view;
mod diagram_cache;
mod editor;
mod export_pdf;
mod fullscreen_view;
mod highlight;
mod history;
mod html_paste;
mod json_ops;
mod json_query;
mod json_view;
mod keymap;
mod math;
mod mermaid;
// cocoa is deprecated in favour of objc2; migrate these call sites together.
#[allow(deprecated)]
mod native_glass;
mod nav;
mod os;
mod paths;
mod platform;
mod preview;
mod rich_blocks;
mod rich_editor;
mod rich_fold;
mod rich_images;
mod rich_lang_picker;
mod rich_model;
mod rich_ops;
pub(crate) mod rich_table;
mod session;
#[cfg(debug_assertions)]
mod test_script;
mod text_stats;
mod theme;
mod tree;
mod tree_dnd;
mod tree_select;
mod updater;
mod view_kind;
mod window_chrome;
mod wrap_layout;

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    actions, canvas, div, px, rgb, size, AnimationExt, AnyElement, App, Bounds, ClipboardItem,
    Context, Div, DragMoveEvent, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    MouseButton, MouseMoveEvent, PathPromptOptions, Pixels, Rgba, ScrollHandle, SharedString,
    Stateful, Window, WindowControlArea, WindowOptions,
};

use csv_view::CsvView;
use editor::Editor;
use json_view::JsonView;
use rich_editor::RichEditor;
use theme::Theme;
use tree::TreeNode;
use view_kind::ViewKind;

actions!(
    zyplus,
    [
        Save,
        ExportMd,
        ExportPdf,
        NewFile,
        NewFolder,
        CloseTab,
        NextTab,
        PrevTab,
        ToggleSidebar,
        ToggleMode,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        OpenFile,
        OpenFolder,
        Find,
        Replace,
        Settings,
        Shortcuts,
        ShowAbout,
        CopyMarkdown,
        CopyPath,
        DeleteSelection,
        CloseOverlay,
        FindNext,
        FindPrev,
        TreeUp,
        TreeDown,
        TreeLeft,
        TreeRight,
        TreeRename,
        TreeDelete,
        TreeSelectUp,
        TreeSelectDown,
        TreeSelectFocused,
        TreeSelectAll,
        TreeToggle,
        TreeFirst,
        TreeLast,
        TreePageUp,
        TreePageDown,
        GoToTab1,
        GoToTab2,
        GoToTab3,
        GoToTab4,
        GoToTab5,
        GoToTab6,
        GoToTab7,
        GoToTab8,
        GoToTab9
    ]
);

/// Written into the notes folder on first run.
const WELCOME_NOTE_NAME: &str = "Welcome.md";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn welcome_note(os: platform::Os) -> String {
    let (tip, mod_prefix, shift_prefix) = match os {
        platform::Os::Mac => ("Press `⌘E` (`Ctrl+E` on Windows and Linux)", "⌘", "⌘⇧"),
        platform::Os::Windows | platform::Os::Linux => ("Press `Ctrl+E`", "Ctrl+", "Ctrl+Shift+"),
    };
    format!(
        r#"# Welcome to Zyplus

**A markdown editor that gets out of the way.** This note lives in your Zyplus folder — edit it, rename it, or delete it. It won't come back.

> [!TIP]
> {tip} to flip this tab between rich text and raw markdown.

## The basics

- **Your notes are plain files.** Everything is a `.md` file in a real folder on disk — no database, no lock-in.
- **New files land here.** This folder is your default; change it in Settings (`{mod_prefix},`).
- **Open anything.** Add more project folders with `{mod_prefix}O`, or open a single file with `{shift_prefix}O`.
- **Pick up where you left off.** Open folders and tabs come back exactly as you left them.

## Beyond plain text

Callouts and syntax-highlighted code work out of the box. Diagrams and math render once you turn on **Mermaid** and **KaTeX** in Settings → Extensions:

```mermaid
flowchart LR
    A[Write] --> B[Save]
```

```latex
e^{{i\pi}} + 1 = 0
```

## Handy shortcuts

| Action | Shortcut |
|---|---|
| New file | `{mod_prefix}N` |
| Save | `{mod_prefix}S` |
| Toggle rich / plain | `{mod_prefix}E` |
| Find | `{mod_prefix}F` |
| Toggle sidebar | `{mod_prefix}B` |
| Export as PDF | `{mod_prefix}P` |
| All shortcuts | `{mod_prefix}/` |

Happy writing!
"#
    )
}

struct Tab {
    id: u64,
    path: String,
    title: String,
    /// The last content known to be on disk.
    saved: text_stats::Fingerprint,
    dirty: bool,
    /// The view mode, as persisted: rich/plain, text/tree/table or table/text.
    mode: String,
    /// Mirror of the editor buffer, for preview and autosave.
    content: String,
    /// Words in `content`, for the status bar. Counted on edit, or after a typing pause
    /// for long text (`words_tick` names the pause this tab is waiting for).
    words: usize,
    words_tick: u64,
    kind: ViewKind,
    view: TabView,
    /// The WYSIWYG editor shown in Rich mode, created on first use. Both
    /// editors report their edits through `tab_edited`, so `content` is the
    /// one source of truth whichever one is visible.
    rich: Option<Entity<RichEditor>>,
}

/// The widget a tab shows. Each one reports its full text back through `on_change`.
#[derive(Clone)]
enum TabView {
    Text(Entity<Editor>),
    Csv(Entity<CsvView>),
    Json(Entity<JsonView>),
}

impl Tab {
    /// Whether the visible view is the rich (WYSIWYG) editor.
    fn is_rich(&self) -> bool {
        matches!(self.kind, ViewKind::Markdown { .. }) && self.mode == "rich"
    }

    /// The editor Find and Replace act on, when the visible view shows text.
    fn searchable(&self, cx: &App) -> Option<Searchable> {
        if self.is_rich() {
            return self.rich.clone().map(Searchable::Rich);
        }
        if !view_kind::shows_text(self.kind, &self.mode) {
            return None;
        }
        match &self.view {
            TabView::Text(editor) => Some(Searchable::Plain(editor.clone())),
            TabView::Csv(view) => Some(Searchable::Plain(view.read(cx).text_editor())),
            TabView::Json(view) => Some(Searchable::Plain(view.read(cx).text_editor())),
        }
    }

    /// Where keyboard focus goes for the visible view.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if let (true, Some(rich)) = (self.is_rich(), &self.rich) {
            return rich.read(cx).focus_handle(cx);
        }
        match &self.view {
            TabView::Text(editor) => editor.read(cx).focus_handle(cx),
            TabView::Csv(view) => view.read(cx).focus_handle(cx),
            TabView::Json(view) => view.read(cx).focus_handle(cx),
        }
    }
}

/// What Find and Replace act on: the plain editor, or the rich editor in Rich mode.
#[derive(Clone)]
enum Searchable {
    Plain(Entity<Editor>),
    Rich(Entity<RichEditor>),
}

impl Searchable {
    fn find_ranges(&self, query: &str, cx: &App) -> Vec<Range<usize>> {
        match self {
            Searchable::Plain(editor) => editor.read(cx).find_ranges(query),
            Searchable::Rich(editor) => editor.read(cx).find_ranges(query),
        }
    }

    fn set_search(&self, ranges: Vec<Range<usize>>, active: Option<Range<usize>>, cx: &mut App) {
        match self {
            Searchable::Plain(editor) => {
                editor.update(cx, |editor, cx| editor.set_search(ranges, active, cx))
            }
            Searchable::Rich(editor) => {
                editor.update(cx, |editor, cx| editor.set_search(ranges, active, cx))
            }
        }
    }

    fn select(&self, range: Range<usize>, cx: &mut App) {
        match self {
            Searchable::Plain(editor) => editor.update(cx, |editor, cx| editor.select(range, cx)),
            Searchable::Rich(editor) => editor.update(cx, |editor, cx| editor.select(range, cx)),
        }
    }

    /// The selection, which is the caret when empty.
    fn selection(&self, cx: &App) -> Range<usize> {
        match self {
            Searchable::Plain(editor) => editor.read(cx).selection(),
            Searchable::Rich(editor) => editor.read(cx).selection(),
        }
    }

    fn replace_at(&self, range: Range<usize>, text: &str, cx: &mut App) {
        match self {
            Searchable::Plain(editor) => {
                editor.update(cx, |editor, cx| editor.replace_at(range, text, cx))
            }
            Searchable::Rich(editor) => {
                editor.update(cx, |editor, cx| editor.replace_at(range, text, cx))
            }
        }
    }

    fn replace_all(&self, query: &str, replacement: &str, cx: &mut App) -> usize {
        match self {
            Searchable::Plain(editor) => editor.update(cx, |editor, cx| {
                editor.replace_all_matches(query, replacement, cx)
            }),
            Searchable::Rich(editor) => editor.update(cx, |editor, cx| {
                editor.replace_all_matches(query, replacement, cx)
            }),
        }
    }
}

/// Sends a viewer's edits to the tab with `tab_id`. Deferred, because the edit
/// can come from inside a workspace update (switching modes, replacing text),
/// and the workspace cannot be updated while it is already being updated.
fn edit_reporter(workspace: Entity<Zyplus>, tab_id: u64) -> Box<dyn Fn(&str, &mut App)> {
    Box::new(move |text, cx| {
        let text = text.to_string();
        let workspace = workspace.clone();
        cx.defer(move |cx| {
            workspace.update(cx, |this, cx| this.tab_edited(tab_id, text, cx));
        });
    })
}

/// Escape in a tab's editor. It closes the open overlay (menu, dialog,
/// settings, find bar), which the editor's own Cancel binding would otherwise
/// swallow. With nothing open it does nothing.
/// Opens the full-screen viewer for a chart fence's source. Deferred like the
/// other reporters: the click comes from inside the editor's update.
fn fullscreen_reporter(
    workspace: Entity<Zyplus>,
) -> Box<dyn Fn(rich_blocks::WidgetKind, &str, &mut App)> {
    Box::new(move |kind, src, cx| {
        let src = src.to_string();
        let workspace = workspace.clone();
        cx.defer(move |cx| {
            workspace.update(cx, |this, cx| this.open_fullscreen(kind, &src, cx));
        });
    })
}

fn cancel_reporter(workspace: Entity<Zyplus>) -> Box<dyn Fn(&mut App)> {
    Box::new(move |cx| {
        let workspace = workspace.clone();
        cx.defer(move |cx| {
            workspace.update(cx, |this, cx| {
                this.close_overlay(None, cx);
            });
        });
    })
}

fn notice_reporter(workspace: Entity<Zyplus>) -> Box<dyn Fn(&str, &mut App)> {
    Box::new(move |msg, cx| {
        let msg = msg.to_string();
        let workspace = workspace.clone();
        cx.defer(move |cx| {
            workspace.update(cx, |this, cx| this.set_notice(msg, true, cx));
        });
    })
}

#[derive(Clone)]
enum MenuAction {
    NewFile(String),
    NewFolder(String),
    Rename(String, bool),
    Delete(String, bool),
    Duplicate(String),
    CopyPath(String),
    Reveal(String),
    CloseProject(String),
    Open(String),
    Save(String),
    Close(String),
    CloseOthers(String),
    CloseAll,
    CopyMarkdown(String),
    ExportMd(String),
    ExportPdf(String),
    Find,
    PickFile,
    OpenFolder,
}

#[derive(Clone)]
struct MenuItem {
    label: &'static str,
    action: MenuAction,
    danger: bool,
    disabled: bool,
    /// Hugeicon name (kebab-case, see `app_icon`) drawn left of the label.
    icon: Option<&'static str>,
}

impl MenuItem {
    fn with_icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    fn disabled_if(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

fn item(label: &'static str, action: MenuAction) -> MenuItem {
    MenuItem {
        label,
        action,
        danger: false,
        disabled: false,
        icon: None,
    }
}

fn danger_item(label: &'static str, action: MenuAction) -> MenuItem {
    MenuItem {
        label,
        action,
        danger: true,
        disabled: false,
        icon: None,
    }
}

#[derive(Clone)]
struct MenuState {
    x: f32,
    y: f32,
    items: Vec<MenuItem>,
}

/// The sliders on the Appearance settings page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slider {
    GlassOpacity,
    TextSize,
}

#[derive(Clone, Copy, PartialEq)]
enum SettingsSection {
    General,
    Appearance,
    Extensions,
    Shortcuts,
    About,
}

#[derive(Clone)]
enum Modal {
    Rename {
        path: String,
        is_folder: bool,
        input: Entity<Editor>,
    },
    NewFolder {
        dir: String,
        input: Entity<Editor>,
    },
    Delete {
        paths: Vec<String>,
        is_folder: bool,
    },
    Unsaved {
        path: String,
    },
    Settings {
        section: SettingsSection,
    },
}

struct FindState {
    query_text: String,
    query: Entity<Editor>,
    replace_text: String,
    replace: Entity<Editor>,
    show_replace: bool,
    matches: Vec<Range<usize>>,
    index: usize,
    /// The buffer changed since the matches were computed.
    dirty: bool,
}

/// A tab being dragged across the tab strip.
#[derive(Clone)]
struct DragTab {
    path: String,
    title: String,
}

/// One or more sidebar rows being dragged onto a folder.
#[derive(Clone)]
struct DragPath {
    paths: Vec<String>,
    label: String,
}

/// The drop the pointer is over: the folder the rows would move into and how to draw it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DropTarget {
    parent: String,
    /// Slot among the folder's entries; `None` drops into a highlighted folder.
    index: Option<usize>,
    cursor: tree_dnd::Cursor,
}

/// Sidebar row geometry, shared by layout, scrolling and drag hit-testing.
const TREE_ROW_H: f32 = 25.0;
const TREE_INSET: f32 = 4.0;
const TREE_INDENT: f32 = 14.0;
/// Left of level-0 row content inside the tree area (padding + row padding).
const TREE_CONTENT_LEFT: f32 = 12.0;

/// What follows the pointer while a tab or row is dragged.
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

struct Zyplus {
    focus: FocusHandle,
    next_tab_id: u64,
    roots: Vec<String>,
    tree: Vec<TreeNode>,
    open_folders: BTreeSet<String>,
    tabs: Vec<Tab>,
    active: Option<String>,
    sidebar_collapsed: bool,
    /// How open the sidebar is, 0..=1, gliding toward `sidebar_collapsed`.
    sidebar_anim: anim::Eased,
    /// Hover amount of the logo / sidebar toggle, 0..=1.
    toggle_hover: anim::Eased,
    default_folder: Option<String>,
    error: Option<SharedString>,
    focus_placed: bool,
    theme_name: String,
    /// Alpha of the frosted frame wash (glass itself is always on).
    glass_opacity: f32,
    editor_zoom: f32,
    /// Settings slider being dragged, if any.
    slider_drag: Option<Slider>,
    /// Where each settings slider track was last painted (window coordinates).
    opacity_track: Rc<Cell<Bounds<Pixels>>>,
    zoom_track: Rc<Cell<Bounds<Pixels>>>,
    /// Cached `WAYLAND_DISPLAY` on Linux so we do not query the environment every frame.
    wayland_display: Option<String>,
    /// Last backdrop appearance sent to `window.set_background_appearance`.
    window_background: Option<gpui::WindowBackgroundAppearance>,
    /// Native macOS 26+ `NSGlassEffectView` inserted below the GPUI view.
    native_glass: native_glass::NativeGlass,
    autosave: bool,
    autosave_tick: u64,
    find: Option<FindState>,
    /// Set when the find bar closes without a window (from its own Escape
    /// handler); the next render gives keyboard focus back to the editor.
    refocus_editor: bool,
    /// Set when a dialog opens from code without a window; the next render
    /// moves keyboard focus into it (its name field, or the window itself).
    focus_modal: bool,
    /// The full-screen chart viewer, when one is open.
    fullscreen: Option<fullscreen_view::FullscreenView>,
    /// Set when the viewer opens without a window; the next render focuses it.
    focus_fullscreen: bool,
    /// Cmd-Q found unsaved tabs and is asking about them one at a time; the
    /// app quits once none is left. Cancelling a dialog stops it.
    quitting: bool,
    /// The stored session could not be read, or came back empty. It is kept
    /// on disk until the user opens something (see `may_overwrite_session`).
    restore_failed: bool,
    menu: Option<MenuState>,
    modal: Option<Modal>,
    dialog_error: Option<SharedString>,
    /// Sidebar selection, keyboard cursor and range anchor (react-arborist's model).
    sel: tree_select::TreeSelection,
    /// Manual order of a folder's entries (folder path to names), set by dragging rows
    /// to a slot inside the same folder. Entries not listed follow in the default order.
    folder_order: std::collections::BTreeMap<String, Vec<String>>,
    /// Where the rows being dragged would land, while a drag is over the tree.
    drop_target: Option<DropTarget>,
    /// The rows of the drag in progress, dimmed in the tree.
    drag_ids: BTreeSet<String>,
    /// Characters typed in the tree to jump to a row by name, and when the last one came.
    type_ahead: (String, Instant),
    /// Which row was clicked and when, to tell a double-click from two clicks.
    last_row_click: Option<(String, Instant)>,
    /// First run before a notes folder has been chosen or skipped.
    welcome: bool,
    /// Built-in extensions turned off in Settings → Extensions.
    disabled_extensions: BTreeSet<String>,
    /// A short status line (export progress and results), cleared by a timer.
    notice: Option<SharedString>,
    notice_tick: u64,
    /// Where the update check and download stand, for the sidebar and About.
    update_status: updater::Status,
    /// Which apps open each file type, read from the OS when Settings opens.
    default_apps: Option<DefaultApps>,
    /// Keyboard focus for the sidebar tree (arrow keys, Enter, F2, Delete).
    tree_focus: FocusHandle,
    tree_scroll: ScrollHandle,
    /// The tab strip's horizontal scroll position.
    tab_scroll: ScrollHandle,
    /// The active tab the strip last scrolled to, so only a change scrolls it.
    tab_scrolled_to: Option<String>,
}

/// LaunchServices claims for the Settings → General rows, in `DEFAULT_APPS` order.
#[derive(Clone, Default)]
struct DefaultApps {
    claimed: [bool; 3],
    error: [Option<SharedString>; 3],
}

/// The "Default … app" rows: label, UTI, and the file extension named in the hint.
const DEFAULT_APPS: [(&str, &str, &str); 3] = [
    ("Default Markdown app", os::uti::MARKDOWN, ".md"),
    ("Default CSV app", os::uti::CSV, ".csv"),
    ("Default JSON app", os::uti::JSON, ".json"),
];

/// The hint under a default-app row, and the button's label, per OS.
fn default_app_hint(os: platform::Os, extension: &str) -> String {
    match os {
        platform::Os::Mac => {
            format!("Open {extension} files with Zyplus when you double-click them.")
        }
        platform::Os::Linux => format!(
            "Open {extension} files with Zyplus from your file manager. Needs the installed \
             .deb (the AppImage has no menu entry)."
        ),
        platform::Os::Windows => format!(
            "Windows lets you choose: opens Settings → Default apps. Pick Zyplus for {extension}."
        ),
    }
}

fn default_app_button_label(os: platform::Os, claimed: bool) -> &'static str {
    if claimed {
        "Zyplus is the default"
    } else if os::default_app_mode(os) == os::DefaultAppMode::OpenSystemSettings {
        "Open Default apps"
    } else {
        "Make default"
    }
}

/// Built-in extensions for Settings → Extensions:
/// (id, toggle element id, name, description, applies to).
const EXTENSIONS: [(&str, &str, &str, &str, &str); 6] = [
    (
        "json",
        "ext-toggle-json",
        "JSON Editor",
        "Opens .json files in a tree, table or text view. Edit values, format, sort, search and repair, with big numbers kept exact.",
        "Applies to .json files.",
    ),
    (
        "csv",
        "ext-toggle-csv",
        "CSV / TSV Editor",
        "Opens .csv and .tsv files in a table or text view. Edit rows and columns with lossless round-tripping for ragged rows.",
        "Applies to .csv and .tsv files.",
    ),
    (
        "chart",
        "ext-toggle-chart",
        "Charts",
        "Renders bar, line, pie, doughnut, and scatter charts from JSON configuration.",
        "Applies to ```chart blocks in markdown.",
    ),
    (
        "mermaid",
        "ext-toggle-mermaid",
        "Mermaid Diagrams",
        "Renders rich interactive diagrams, sequence charts, git graphs, and flowcharts directly in markdown preview.",
        "Applies to ```mermaid blocks in markdown.",
    ),
    (
        "katex",
        "ext-toggle-katex",
        "LaTeX Math (KaTeX)",
        "Fast math typesetting engine that transforms LaTeX equations into formatted mathematical expressions.",
        "Applies to ```latex, ```math, ```katex and ```tex blocks in markdown.",
    ),
    (
        "codefiles",
        "ext-toggle-codefiles",
        "Code & Config Files",
        "Syntax highlighting and basic editor for various code, config and script files.",
        "Applies to code and config file types, such as .yaml, .rs and .ts.",
    ),
];

fn is_untitled(title: &str) -> bool {
    if title == "Untitled.md" {
        return true;
    }
    title
        .strip_prefix("Untitled ")
        .and_then(|rest| rest.strip_suffix(".md"))
        .map(|number| number.trim().parse::<u32>().is_ok())
        .unwrap_or(false)
}

/// The tab the Cmd-1…9 keys select: the nth tab, 9 meaning the last one. `None`
/// when there is no such tab; the key then does nothing.
fn goto_index(len: usize, number: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let index = if number == 9 {
        len - 1
    } else {
        number.checked_sub(1)?
    };
    (index < len).then_some(index)
}

/// The active tab after `closed` is removed. Closing another tab keeps the
/// active one; closing the active tab activates the last remaining tab.
fn active_after_close(active: Option<&str>, closed: &str, remaining: &[String]) -> Option<String> {
    if active != Some(closed) {
        return active.map(str::to_string);
    }
    remaining.last().cloned()
}

/// `path` after `old` was renamed or moved to `new`: `path` itself or anything
/// inside `old` moves with it, anything else is unchanged. A sibling that only
/// shares the prefix (`/n/foo` vs `/n/foobar`) is not inside `old`.
fn remapped_path(path: &str, old: &str, new: &str) -> String {
    if paths::is_under(path, old) {
        format!("{}{}", new, &path[old.len()..])
    } else {
        path.to_string()
    }
}

/// The first tab with edits nobody has decided about, for the quit prompt.
fn first_unsaved<'a>(tabs: impl IntoIterator<Item = (&'a str, bool)>) -> Option<&'a str> {
    tabs.into_iter()
        .find(|(_, dirty)| *dirty)
        .map(|(path, _)| path)
}

/// Whether the workspace may write the session file. After a restore that came
/// back empty (or a session that could not be read), the stored one is kept
/// until the user opens something.
fn may_overwrite_session(restore_failed: bool, roots: usize, tabs: usize) -> bool {
    !(restore_failed && roots == 0 && tabs == 0)
}

/// The live hint under a name field: empty is "not finished yet", not an error.
fn live_name_error(typed: &str) -> Option<String> {
    let name = typed.trim();
    if name.is_empty() {
        None
    } else {
        paths::invalid_name_reason(name)
    }
}

/// Picks the initial theme id from a stored session: valid ids are kept, the
/// legacy `"glass"` id (glass is now an orthogonal, always-on setting), empty
/// and unknown ids fall back to `theme::DEFAULT_THEME`.
fn initial_theme(stored: Option<&str>) -> String {
    match stored {
        Some(id) if theme::THEMES.iter().any(|option| option.id == id) => id.to_string(),
        _ => theme::DEFAULT_THEME.to_string(),
    }
}

/// Subtitle for Settings → Appearance → Glass opacity, naming the active OS
/// backdrop blur mechanism.
fn glass_description(os: platform::Os) -> &'static str {
    match os {
        platform::Os::Mac => {
            "Translucent frame and sidebar using Liquid Glass on macOS 26+, vibrancy blur on older macOS. Works with every theme."
        }
        platform::Os::Windows => {
            "Frosted translucent frame and sidebar using Windows Acrylic blur. Works with every theme."
        }
        platform::Os::Linux => {
            "Frosted translucent frame and sidebar using Wayland compositor blur (KDE blur protocol; opaque on X11). Works with every theme."
        }
    }
}

/// The label for "reveal this path in the OS file browser".
fn reveal_label() -> &'static str {
    reveal_label_for(platform::Os::current())
}

fn reveal_label_for(os: platform::Os) -> &'static str {
    match os {
        platform::Os::Mac => "Reveal in Finder",
        platform::Os::Windows => "Show in File Explorer",
        platform::Os::Linux => "Show in File Manager",
    }
}

/// The sidebar row menu (`buildNodeMenuItems` in `FileTree.tsx`). Folders and
/// files get different lists; a project root can only be closed.
fn row_menu_items(path: &str, is_folder: bool, is_root: bool) -> Vec<MenuItem> {
    let p = || path.to_string();
    if is_folder && is_root {
        return vec![
            item("New File", MenuAction::NewFile(p())).with_icon("file-add"),
            item("New Folder", MenuAction::NewFolder(p())).with_icon("folder-add"),
            item(reveal_label(), MenuAction::Reveal(p())).with_icon("folder-open"),
            item("Copy Path", MenuAction::CopyPath(p())).with_icon("clipboard"),
            danger_item("Close Project", MenuAction::CloseProject(p())).with_icon("cancel01"),
        ];
    }
    if is_folder {
        return vec![
            item("New File", MenuAction::NewFile(p())).with_icon("file-add"),
            item("New Folder", MenuAction::NewFolder(p())).with_icon("folder-add"),
            item("Rename", MenuAction::Rename(p(), true)).with_icon("pencil-edit01"),
            item(reveal_label(), MenuAction::Reveal(p())).with_icon("folder-open"),
            item("Copy Path", MenuAction::CopyPath(p())).with_icon("clipboard"),
            danger_item("Delete", MenuAction::Delete(p(), true)).with_icon("trash"),
        ];
    }
    vec![
        item("Open", MenuAction::Open(p())).with_icon("external-link"),
        item("Rename", MenuAction::Rename(p(), false)).with_icon("pencil-edit01"),
        item("Duplicate", MenuAction::Duplicate(p())).with_icon("copy01"),
        item(reveal_label(), MenuAction::Reveal(p())).with_icon("folder-open"),
        item("Copy Path", MenuAction::CopyPath(p())).with_icon("clipboard"),
        // File-level actions.
        item("Copy Markdown", MenuAction::CopyMarkdown(p())).with_icon("copy01"),
        item("Export Markdown…", MenuAction::ExportMd(p())).with_icon("file-export"),
        danger_item("Delete", MenuAction::Delete(p(), false)).with_icon("trash"),
    ]
}

/// Empty tree space: new items in the first project, then the open actions.
/// `first_root` is `None` with no project.
fn tree_area_items(first_root: Option<&str>) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if let Some(root) = first_root {
        items.push(item("New File", MenuAction::NewFile(root.to_string())).with_icon("file-add"));
        items.push(
            item("New Folder", MenuAction::NewFolder(root.to_string())).with_icon("folder-add"),
        );
    }
    items.push(item("Open File...", MenuAction::PickFile).with_icon("file01"));
    items.push(item("Add Project Folder...", MenuAction::OpenFolder).with_icon("folder-open"));
    items
}

/// A tab's right-click menu (`handleTabContextMenu` in `TabBar.tsx`). Save is
/// disabled while the tab is clean; Reveal appears only for a path on disk.
fn tab_menu_items(path: &str, dirty: bool, on_disk: bool) -> Vec<MenuItem> {
    let p = || path.to_string();
    let mut items = vec![
        item("Save", MenuAction::Save(p()))
            .with_icon("floppy-disk")
            .disabled_if(!dirty),
        item("Close", MenuAction::Close(p())).with_icon("cancel01"),
        item("Close Others", MenuAction::CloseOthers(p())).with_icon("multiplication-sign"),
        item("Close All", MenuAction::CloseAll).with_icon("multiplication-sign"),
    ];
    if on_disk {
        items.push(item(reveal_label(), MenuAction::Reveal(p())).with_icon("folder-open"));
    }
    items.push(item("Copy Path", MenuAction::CopyPath(p())).with_icon("clipboard"));
    items
}

/// The tab bar's ⋯ menu (`handleActionsMenu` in `TabBar.tsx`). A different list
/// from the tab's right-click menu.
fn actions_menu_items(path: &str, dirty: bool, on_disk: bool) -> Vec<MenuItem> {
    let p = || path.to_string();
    let mut items = vec![
        item("Save", MenuAction::Save(p()))
            .with_icon("floppy-disk")
            .disabled_if(!dirty),
        item("Find in document", MenuAction::Find).with_icon("search01"),
        item("Copy Markdown", MenuAction::CopyMarkdown(p())).with_icon("copy01"),
        item("Copy Path", MenuAction::CopyPath(p())).with_icon("clipboard"),
        item("Export as .md", MenuAction::ExportMd(p())).with_icon("file-export"),
        item("Export as PDF…", MenuAction::ExportPdf(p())).with_icon("pdf01"),
    ];
    if on_disk {
        items.push(item(reveal_label(), MenuAction::Reveal(p())).with_icon("folder-open"));
    }
    items
}

impl Zyplus {
    fn new(cx: &mut Context<Self>) -> Self {
        let default_theme = initial_theme(None);
        let mut this = Self {
            focus: cx.focus_handle(),
            next_tab_id: 1,
            roots: Vec::new(),
            tree: Vec::new(),
            open_folders: BTreeSet::new(),
            tabs: Vec::new(),
            active: None,
            sidebar_collapsed: false,
            sidebar_anim: anim::Eased::new(1.0, SIDEBAR_ANIM_MS),
            toggle_hover: anim::Eased::new(0.0, 140),
            default_folder: None,
            error: None,
            focus_placed: false,
            theme_name: default_theme,
            glass_opacity: theme::GLASS_OPACITY_DEFAULT,
            editor_zoom: rich_editor::ZOOM_DEFAULT,
            slider_drag: None,
            opacity_track: Rc::default(),
            zoom_track: Rc::default(),
            wayland_display: window_chrome::wayland_display_env(platform::Os::current()),
            window_background: None,
            native_glass: native_glass::NativeGlass::default(),
            autosave: false,
            autosave_tick: 0,
            find: None,
            refocus_editor: false,
            focus_modal: false,
            fullscreen: None,
            focus_fullscreen: false,
            quitting: false,
            restore_failed: false,
            menu: None,
            modal: None,
            dialog_error: None,
            sel: tree_select::TreeSelection::default(),
            folder_order: std::collections::BTreeMap::new(),
            drop_target: None,
            drag_ids: BTreeSet::new(),
            type_ahead: (String::new(), Instant::now()),
            last_row_click: None,
            welcome: false,
            disabled_extensions: BTreeSet::new(),
            notice: None,
            notice_tick: 0,
            update_status: updater::Status::default(),
            default_apps: None,
            tree_focus: cx.focus_handle(),
            tree_scroll: ScrollHandle::new(),
            tab_scroll: ScrollHandle::new(),
            tab_scrolled_to: None,
        };

        let stored = match session::load() {
            Ok(stored) => stored,
            Err(err) => {
                // Unreadable: not overwritten until the user opens something.
                eprintln!("zyplus: could not read the saved session: {err}");
                this.restore_failed = true;
                None
            }
        };
        // First run: nothing saved, or a saved session with no folders, tabs or
        // notes folder. Skip keeps `default_folder` as "" so it is not first run.
        let first_run = match &stored {
            None => true,
            Some(saved) => {
                saved.roots.is_empty() && saved.tabs.is_empty() && saved.default_folder.is_none()
            }
        };

        let mut restored = false;
        let mut migrated_theme = false;
        if let Some(stored) = stored {
            let had_content = !stored.roots.is_empty() || !stored.tabs.is_empty();
            let theme_name = initial_theme(Some(&stored.theme));
            migrated_theme = stored.theme == "glass";
            this.theme_name = theme_name;
            this.glass_opacity = theme::clamp_glass_opacity(stored.glass_opacity);
            this.editor_zoom = rich_editor::clamp_zoom(stored.editor_zoom);
            this.autosave = stored.autosave;
            this.sidebar_collapsed = stored.sidebar_collapsed;
            this.sidebar_anim
                .snap(if stored.sidebar_collapsed { 0.0 } else { 1.0 });
            this.default_folder = stored.default_folder;
            this.disabled_extensions = stored.disabled_extensions.into_iter().collect();

            let open: BTreeSet<String> = stored.open_folders.into_iter().collect();
            // A folder or file that is gone is dropped without a message.
            for root in &stored.roots {
                if let Ok(node) = tree::read_project_node(root, &open) {
                    this.roots.push(root.clone());
                    this.tree.push(node);
                }
            }
            this.open_folders = open;
            this.folder_order = stored.folder_order.clone();
            this.apply_folder_order();

            let wanted_active = stored.active_file_path.clone();
            for tab in stored.tabs {
                if let Ok(content) = tree::read_text_file(&tab.file_path) {
                    this.push_tab(&tab.file_path, Some(&tab.mode), content, cx);
                }
            }
            if let Some(path) = wanted_active {
                if this.tabs.iter().any(|tab| tab.path == path) {
                    this.active = Some(path);
                }
            }
            restored = !this.roots.is_empty() || !this.tabs.is_empty();
            if had_content && !restored {
                this.restore_failed = true;
            }
        }

        // The notes folder is created with Welcome.md open. The Welcome screen
        // is the fallback when that cannot be written.
        if first_run && !restored && !this.create_notes_folder(cx) {
            this.welcome = true;
        }

        if (!restored || migrated_theme)
            && may_overwrite_session(this.restore_failed, this.roots.len(), this.tabs.len())
        {
            this.persist();
        }
        this
    }

    fn finish_welcome(&mut self, cx: &mut Context<Self>) {
        self.welcome = false;
        self.focus_placed = false;
        self.persist();
        cx.notify();
    }

    fn skip_welcome(&mut self, cx: &mut Context<Self>) {
        self.default_folder = Some(String::new());
        self.finish_welcome(cx);
    }

    fn create_default_folder(&mut self, cx: &mut Context<Self>) {
        if self.create_notes_folder(cx) {
            self.finish_welcome(cx);
        }
    }

    fn create_notes_folder(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(folder) = paths::default_folder_path() else {
            self.error = Some("Could not find the application data folder.".into());
            cx.notify();
            return false;
        };
        let dir = folder.to_string_lossy().into_owned();
        if let Err(err) = tree::ensure_folder(&dir) {
            self.error = Some(err.into());
            cx.notify();
            return false;
        }
        let note = paths::display_join(&dir, WELCOME_NOTE_NAME);
        if !paths::path_exists(&note) {
            let _ = tree::write_text_file(&note, &welcome_note(platform::Os::current()));
        }
        match tree::read_project_node(&dir, &BTreeSet::new()) {
            Ok(node) => {
                self.roots.push(dir.clone());
                self.tree.push(node);
                self.open_folders.insert(dir.clone());
                self.default_folder = Some(dir);
                self.open_document(&note, None, cx);
                self.persist();
                true
            }
            Err(err) => {
                self.error = Some(err.into());
                cx.notify();
                false
            }
        }
    }

    fn active_index(&self) -> Option<usize> {
        let active = self.active.as_deref()?;
        self.tabs.iter().position(|tab| tab.path == active)
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.active_index().map(|index| &self.tabs[index])
    }

    /// What Find and Replace act on for the active tab. `None` when the visible
    /// view shows no text (JSON tree, CSV table).
    fn active_searchable(&self, cx: &App) -> Option<Searchable> {
        self.active_tab()?.searchable(cx)
    }

    /// Creates the rich editor of tab `index` the first time it is needed, and
    /// reports its edits to that tab.
    fn ensure_rich(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.tabs[index].rich.is_some() {
            return;
        }
        let content = self.tabs[index].content.clone();
        let path = self.tabs[index].path.clone();
        let tab_id = self.tabs[index].id;
        let theme_name = self.theme_name.clone();
        let glass = self.effective_glass();
        let editor_zoom = self.editor_zoom;
        let charts = self.extension_enabled("chart");
        let mermaid = self.extension_enabled("mermaid");
        let katex = self.extension_enabled("katex");
        let workspace = cx.entity();
        let rich = cx.new(|cx| {
            let mut editor = RichEditor::new(cx);
            editor.theme_name = theme_name;
            editor.glass = glass;
            editor.set_zoom(editor_zoom, cx);
            editor.set_file_path(Some(std::path::PathBuf::from(&path)), cx);
            editor.set_charts_enabled(charts, cx);
            editor.set_mermaid_enabled(mermaid, cx);
            editor.set_katex_enabled(katex, cx);
            editor.set_text(&content, cx);
            editor
        });
        rich.update(cx, |editor, _| {
            editor.on_change = Some(edit_reporter(workspace.clone(), tab_id));
            editor.on_fullscreen = Some(fullscreen_reporter(workspace.clone()));
            editor.on_cancel = Some(cancel_reporter(workspace.clone()));
            editor.on_notice = Some(notice_reporter(workspace));
        });
        self.tabs[index].rich = Some(rich);
    }

    /// Glass is always on; this is false only where the OS cannot blur the backdrop.
    fn effective_glass(&self) -> bool {
        window_chrome::supports_window_blur(
            platform::Os::current(),
            self.wayland_display.as_deref(),
        )
    }

    fn theme(&self, window: &Window, native_glass: bool) -> Theme {
        Theme::for_name(&self.theme_name, window.appearance())
            .with_glass_native(true, native_glass)
            .with_frame_opacity(self.glass_opacity)
    }

    /// Moves keyboard focus into the dialog that just opened: its name field,
    /// or the window for the dialogs without one (so typing does not go into
    /// the document behind).
    fn focus_open_modal(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.modal {
            Some(Modal::Rename { input, .. }) | Some(Modal::NewFolder { input, .. }) => {
                let handle = input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            Some(_) => window.focus(&self.focus, cx),
            None => {}
        }
    }

    fn focus_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            let handle = tab.focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// Whether a built-in extension (json, csv, chart, codefiles) is on.
    fn extension_enabled(&self, id: &str) -> bool {
        !self.disabled_extensions.contains(id)
    }

    fn persist(&mut self) {
        if !may_overwrite_session(self.restore_failed, self.roots.len(), self.tabs.len()) {
            return;
        }
        self.restore_failed = false;
        let stored = session::Session {
            roots: self.roots.clone(),
            default_folder: self.default_folder.clone(),
            tabs: self
                .tabs
                .iter()
                .map(|tab| session::PersistedTab {
                    file_path: tab.path.clone(),
                    mode: tab.mode.clone(),
                })
                .collect(),
            active_file_path: self.active.clone(),
            sidebar_collapsed: self.sidebar_collapsed,
            autosave: self.autosave,
            open_folders: self.open_folders.iter().cloned().collect(),
            theme: self.theme_name.clone(),
            glass_opacity: self.glass_opacity,
            editor_zoom: self.editor_zoom,
            disabled_extensions: self.disabled_extensions.iter().cloned().collect(),
            folder_order: self.folder_order.clone(),
            ..session::Session::default()
        };
        let _ = session::save(&stored);
    }

    /// Opens `path` as a tab in the view its extension picks. `mode` is the
    /// persisted view mode (a restore); `None` opens the view's default. A mode
    /// the view does not offer falls back to the view's default.
    fn push_tab(
        &mut self,
        path: &str,
        mode: Option<&str>,
        content: String,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.iter().any(|tab| tab.path == path) {
            self.active = Some(path.to_string());
            return;
        }
        let kind = view_kind::kind_for_path(path, |id| self.extension_enabled(id));
        if let ViewKind::Markdown {
            language: Some(language),
        }
        | ViewKind::Text {
            language: Some(language),
        } = kind
        {
            // The first coloured frame would otherwise stall on loading the grammars.
            highlight::prewarm(language);
        }
        let wanted = match mode {
            Some(stored) => view_kind::normalize_mode(kind, stored),
            None => view_kind::default_mode(kind),
        };
        let theme_name = self.theme_name.clone();
        let glass = self.effective_glass();
        let editor_zoom = self.editor_zoom;
        let workspace = cx.entity();
        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;

        let (view, mode) = match kind {
            ViewKind::Csv => {
                let csv = cx.new(|cx| CsvView::new(path, &content, &theme_name, cx));
                csv.update(cx, |view, cx| {
                    view.set_glass(glass, cx);
                    view.on_change = Some(edit_reporter(workspace.clone(), tab_id));
                    if let Some(wanted) = wanted {
                        view.select_mode(wanted, None, cx);
                    }
                });
                let text = csv.read(cx).text_editor();
                text.update(cx, |editor, cx| {
                    editor.on_cancel = Some(cancel_reporter(workspace.clone()));
                    editor.set_zoom(editor_zoom, cx);
                });
                let mode = csv.read(cx).mode();
                (TabView::Csv(csv), mode)
            }
            ViewKind::Json => {
                let json = cx.new(|cx| JsonView::new(&content, &theme_name, cx));
                json.update(cx, |view, cx| {
                    view.set_glass(glass, cx);
                    view.on_change = Some(edit_reporter(workspace.clone(), tab_id));
                    if let Some(wanted) = wanted {
                        view.set_mode(wanted, cx);
                    }
                });
                let text = json.read(cx).text_editor();
                text.update(cx, |editor, cx| {
                    editor.on_cancel = Some(cancel_reporter(workspace.clone()));
                    editor.set_zoom(editor_zoom, cx);
                });
                let mode = json.read(cx).mode();
                (TabView::Json(json), mode)
            }
            ViewKind::Markdown { language } | ViewKind::Text { language } => {
                let editor = cx.new(|cx| {
                    let mut editor = Editor::new(false, cx);
                    editor.set_text(&content, cx);
                    editor.theme_name = theme_name.clone();
                    editor.glass = glass;
                    editor.set_zoom(editor_zoom, cx);
                    editor
                });
                editor.update(cx, |editor, cx| {
                    editor.on_change = Some(edit_reporter(workspace.clone(), tab_id));
                    editor.on_cancel = Some(cancel_reporter(workspace.clone()));
                    editor.set_language(language);
                    cx.notify();
                });
                (TabView::Text(editor), wanted.unwrap_or("plain"))
            }
        };

        self.tabs.push(Tab {
            id: tab_id,
            path: path.to_string(),
            title: paths::basename_of(path),
            saved: text_stats::Fingerprint::of(&content),
            dirty: false,
            mode: mode.to_string(),
            words: text_stats::count_words(&content),
            words_tick: 0,
            content,
            kind,
            view,
            rich: None,
        });
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) {
            if self.tabs[index].is_rich() {
                self.ensure_rich(index, cx);
            }
        }
        self.active = Some(path.to_string());
        self.error = None;
    }

    fn tab_edited(&mut self, tab_id: u64, text: String, cx: &mut Context<Self>) {
        let mut recount = None;
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.dirty = !tab.saved.matches(&text);
            if text.len() <= text_stats::WORDS_SYNC_LIMIT {
                tab.words = text_stats::count_words(&text);
            } else {
                tab.words_tick += 1;
                recount = Some(tab.words_tick);
            }
            tab.content = text;
        }
        if let Some(tick) = recount {
            self.schedule_word_count(tab_id, tick, cx);
        }
        if let Some(find) = self.find.as_mut() {
            find.dirty = true;
        }
        self.schedule_autosave(cx);
        cx.notify();
    }

    /// Counts the words of a long text once typing pauses, so each keystroke does not rescan it.
    fn schedule_word_count(&mut self, tab_id: u64, tick: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    if tab.words_tick == tick {
                        tab.words = text_stats::count_words(&tab.content);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_document(&mut self, path: &str, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.welcome = false;
        if self.tabs.iter().any(|tab| tab.path == path) {
            self.active = Some(path.to_string());
            if let Some(window) = window {
                self.focus_editor(window, cx);
            }
            self.persist();
            cx.notify();
            return;
        }

        let content = match tree::read_text_file(path) {
            Ok(content) => content,
            Err(err) => {
                self.error = Some(err.into());
                cx.notify();
                return;
            }
        };

        self.push_tab(path, None, content, cx);

        if let Some(folder) = self
            .roots
            .iter()
            .find(|root| paths::is_under(path, root))
            .cloned()
        {
            self.open_folders.insert(folder);
        }

        if let Some(window) = window {
            self.focus_editor(window, cx);
        }
        self.persist();
        cx.notify();
    }

    fn save_path(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.tabs.iter().position(|tab| tab.path == path) else {
            return false;
        };
        match tree::write_text_file(path, &self.tabs[index].content) {
            Ok(()) => {
                self.tabs[index].saved = text_stats::Fingerprint::of(&self.tabs[index].content);
                self.tabs[index].dirty = false;
                self.error = None;
                self.persist();
                cx.notify();
                true
            }
            Err(err) => {
                self.error = Some(err.into());
                cx.notify();
                false
            }
        }
    }

    fn save_active(&mut self, cx: &mut Context<Self>) -> bool {
        match self.active.clone() {
            Some(path) => self.save_path(&path, cx),
            None => false,
        }
    }

    fn close_tab_now(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.path == path) else {
            return;
        };
        self.tabs.remove(index);
        let remaining: Vec<String> = self.tabs.iter().map(|tab| tab.path.clone()).collect();
        self.active = active_after_close(self.active.as_deref(), path, &remaining);
        self.focus_editor(window, cx);
        self.persist();
        cx.notify();
    }

    fn request_close(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.path == path) else {
            return;
        };
        let dirty = tab.dirty;
        let title = tab.title.clone();
        if !dirty {
            self.close_tab_now(path, window, cx);
            return;
        }
        if self.autosave || is_untitled(&title) {
            if self.save_path(path, cx) {
                self.close_tab_now(path, window, cx);
            }
            return;
        }
        self.dialog_error = None;
        self.focus_modal = true;
        self.modal = Some(Modal::Unsaved {
            path: path.to_string(),
        });
        cx.notify();
    }

    fn close_others(&mut self, keep: &str, window: &mut Window, cx: &mut Context<Self>) {
        let remove: Vec<String> = self
            .tabs
            .iter()
            .filter(|tab| tab.path != keep && !tab.dirty)
            .map(|tab| tab.path.clone())
            .collect();
        for path in remove {
            self.close_tab_now(&path, window, cx);
        }
        self.active = Some(keep.to_string());
        self.focus_editor(window, cx);
        self.persist();
        cx.notify();
    }

    fn close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remove: Vec<String> = self
            .tabs
            .iter()
            .filter(|tab| !tab.dirty)
            .map(|tab| tab.path.clone())
            .collect();
        for path in remove {
            self.close_tab_now(&path, window, cx);
        }
        self.focus_editor(window, cx);
        cx.notify();
    }

    /// Rewrites the tabs, the active path, the sidebar selection and cursor,
    /// and the open folders after `old` changed its name or moved somewhere else.
    fn remap_paths(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        // The manual order follows a renamed folder, a renamed entry, and forgets an
        // entry that moved to another folder (the move places it in its new one).
        self.folder_order = std::mem::take(&mut self.folder_order)
            .into_iter()
            .map(|(dir, names)| (remapped_path(&dir, old, new), names))
            .collect();
        let (old_dir, new_dir) = (paths::dirname_of(old), paths::dirname_of(new));
        let (old_name, new_name) = (paths::basename_of(old), paths::basename_of(new));
        if let Some(names) = self.folder_order.get_mut(&old_dir) {
            if old_dir == new_dir {
                for name in names.iter_mut().filter(|name| **name == old_name) {
                    *name = new_name.clone();
                }
            } else {
                names.retain(|name| *name != old_name);
            }
        }
        let disabled = self.disabled_extensions.clone();
        for tab in &mut self.tabs {
            if paths::is_under(&tab.path, old) {
                tab.path = remapped_path(&tab.path, old, new);
                tab.title = paths::basename_of(&tab.path);
                if let Some(rich) = &tab.rich {
                    let new_file = std::path::PathBuf::from(&tab.path);
                    rich.update(cx, |editor, cx| editor.set_file_path(Some(new_file), cx));
                }
                if let TabView::Text(editor) = &tab.view {
                    let new_kind = view_kind::kind_for_path(&tab.path, |id| !disabled.contains(id));
                    if let ViewKind::Markdown { language } | ViewKind::Text { language } = new_kind
                    {
                        tab.kind = new_kind;
                        tab.mode = view_kind::normalize_mode(new_kind, &tab.mode)
                            .unwrap_or("plain")
                            .to_string();
                        editor.update(cx, |editor, _| editor.set_language(language));
                    }
                }
            }
        }
        if let Some(active) = self.active.clone() {
            self.active = Some(remapped_path(&active, old, new));
        }
        self.sel.remap(|id| remapped_path(id, old, new));
        if let Some((clicked, at)) = self.last_row_click.clone() {
            self.last_row_click = Some((remapped_path(&clicked, old, new), at));
        }
        self.open_folders = self
            .open_folders
            .iter()
            .map(|id| remapped_path(id, old, new))
            .collect();
    }

    /// Drops rows on `dest_dir` (react-arborist's `onMove`). Rows not yet in that
    /// folder move into it; with a slot, all of them are then placed there among
    /// the folder's entries, which is also how rows are reordered inside one folder.
    /// `slot` counts the folder's entries as shown before the drop. One failed
    /// item does not stop the rest; the first failure is reported once.
    fn move_into(
        &mut self,
        paths_to_move: &[String],
        dest_dir: &str,
        slot: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        // The dragged rows, in the order they are on screen.
        let ids = self.tree_row_ids();
        let mut dragged: Vec<String> = paths::top_level(paths_to_move)
            .into_iter()
            .filter(|src| !self.roots.iter().any(|root| root == src))
            .filter(|src| paths::can_drop_into(src, dest_dir))
            .collect();
        dragged.sort_by_key(|src| ids.iter().position(|id| id == src).unwrap_or(usize::MAX));

        let before = self.child_names(dest_dir);
        let mut moved = false;
        let mut failure: Option<String> = None;
        // Entries that are in `dest_dir` once the loop is done.
        let mut landed: Vec<String> = Vec::new();
        // A folder and a file inside it can both be selected: the file travels
        // with the folder, so `top_level` leaves it out.
        for src in &dragged {
            let name = paths::basename_of(src);
            let new_path = paths::display_join(dest_dir, &name);
            if new_path == *src {
                landed.push(name);
                continue;
            }
            match tree::rename_path(src, &new_path) {
                Ok(()) => {
                    self.remap_paths(src, &new_path, cx);
                    moved = true;
                    landed.push(name);
                }
                Err(err) => {
                    failure.get_or_insert(err);
                }
            }
        }
        if moved {
            self.refresh_tree(cx);
        }
        let mut reordered = false;
        if let (Some(slot), false) = (slot, landed.is_empty()) {
            let current = self.child_names(dest_dir);
            let mut order = tree_dnd::reordered(&before, &landed, slot);
            // Anything the drop did not mention (a new file) stays where it sorts.
            order.retain(|name| current.contains(name));
            for name in &current {
                if !order.contains(name) {
                    order.push(name.clone());
                }
            }
            reordered = order != current;
            self.folder_order.insert(dest_dir.to_string(), order);
            self.apply_folder_order();
        }
        if moved || reordered {
            self.persist();
        }
        match failure {
            Some(err) => self.error = Some(err.into()),
            None if moved || reordered => self.error = None,
            None => {}
        }
        cx.notify();
    }

    /// Applies a click on a sidebar row like react-arborist: Command/Ctrl toggles the
    /// row, Shift extends from the anchor, a plain click selects only this row.
    /// Returns true for a plain click, which also activates the row.
    fn click_row(&mut self, id: &str, modifiers: &gpui::Modifiers, cx: &App) -> bool {
        if modifiers.secondary(cx) {
            if self.sel.contains(id) {
                self.sel.deselect(id);
            } else {
                self.sel.select_multi(id);
            }
            false
        } else if modifiers.shift {
            let ids = self.tree_row_ids();
            self.sel.select_contiguous(&ids, id);
            false
        } else {
            self.sel.select(id);
            true
        }
    }

    /// Drops a dragged tab in front of `target`, or at the end for `None`.
    fn reorder_tab(&mut self, id: &str, target: Option<&str>, cx: &mut Context<Self>) {
        if target == Some(id) {
            return;
        }
        let Some(from) = self.tabs.iter().position(|tab| tab.path == id) else {
            return;
        };
        let tab = self.tabs.remove(from);
        let to = match target {
            Some(target) => self
                .tabs
                .iter()
                .position(|tab| tab.path == target)
                .unwrap_or(self.tabs.len()),
            None => self.tabs.len(),
        };
        self.tabs.insert(to, tab);
        self.persist();
        cx.notify();
    }

    /// True when this is the second click on the same row within a moment.
    fn register_row_click(&mut self, id: &str) -> bool {
        let now = Instant::now();
        let double = matches!(
            &self.last_row_click,
            Some((last, at)) if last == id && now.duration_since(*at) < Duration::from_millis(400)
        );
        self.last_row_click = if double {
            None
        } else {
            Some((id.to_string(), now))
        };
        double
    }

    // ---- sidebar keyboard (the react-arborist key map) ---------------------
    //
    // Arrows move only the cursor; Space / Cmd-Down select and open it; Shift-arrows
    // extend the selection; Enter or F2 renames; Backspace deletes; `a` / `A` create
    // a file / folder; `*` opens the siblings; typing a name jumps to it.

    fn tree_rows(&self) -> Vec<tree::Row> {
        tree::visible_rows(&self.tree, &self.open_folders)
    }

    fn tree_row_ids(&self) -> Vec<String> {
        self.tree_rows().into_iter().map(|row| row.id).collect()
    }

    /// The visible row the keyboard cursor is on.
    fn tree_cursor_row(&self) -> Option<tree::Row> {
        let id = self.sel.focus()?;
        self.tree_rows().into_iter().find(|row| row.id == id)
    }

    /// Moves the keyboard cursor to the row at `index` and scrolls it into view.
    fn tree_focus_index(
        &mut self,
        rows: &[tree::Row],
        index: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(row) = rows.get(index) {
            self.sel.set_focus(&row.id);
            self.scroll_tree_to(index);
        }
        self.refocus_editor = false;
        window.focus(&self.tree_focus, cx);
    }

    /// Arrow keys: move the cursor, or open and close folders (see `nav::tree_move`).
    /// With `extend` (Shift), Up and Down also grow the selection.
    fn tree_nav(
        &mut self,
        key: nav::TreeKey,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.tree_rows();
        let shapes: Vec<nav::RowShape> = rows
            .iter()
            .map(|row| nav::RowShape {
                depth: row.depth,
                is_folder: row.is_folder,
                is_open: row.is_open,
            })
            .collect();
        let current = self
            .sel
            .focus()
            .and_then(|id| rows.iter().position(|row| row.id == id));
        match nav::tree_move(&shapes, current, key) {
            nav::TreeMove::Nothing => {}
            nav::TreeMove::Select(index) => {
                let vertical = matches!(key, nav::TreeKey::Up | nav::TreeKey::Down);
                if let (true, true, Some(from)) = (extend, vertical, current) {
                    let target = rows[index].id.clone();
                    if self.sel.contains(&rows[from].id) {
                        let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
                        self.sel.select_contiguous(&ids, &target);
                    } else {
                        self.sel.select_multi(&target);
                    }
                    self.scroll_tree_to(index);
                    self.refocus_editor = false;
                    window.focus(&self.tree_focus, cx);
                } else {
                    self.tree_focus_index(&rows, index, window, cx);
                }
            }
            nav::TreeMove::Expand(index) | nav::TreeMove::Collapse(index) => {
                let id = rows[index].id.clone();
                self.toggle_folder(&id, cx);
                self.refocus_editor = false;
                window.focus(&self.tree_focus, cx);
            }
        }
        cx.notify();
    }

    /// Keeps the sidebar row at `index` on screen, scrolling only when it is
    /// out of view.
    fn scroll_tree_to(&self, index: usize) {
        let viewport = f32::from(self.tree_scroll.bounds().size.height);
        if viewport <= 0.0 {
            return;
        }
        let offset = self.tree_scroll.offset();
        let shown = -f32::from(offset.y);
        let top = TREE_INSET + index as f32 * TREE_ROW_H;
        let bottom = top + TREE_ROW_H;
        let target = if top < shown {
            Some(top - TREE_INSET)
        } else if bottom > shown + viewport {
            Some(bottom + TREE_INSET - viewport)
        } else {
            None
        };
        if let Some(target) = target {
            self.tree_scroll
                .set_offset(gpui::point(offset.x, px(-target)));
        }
    }

    /// The first and last row index at least partly in view.
    fn tree_visible_range(&self, len: usize) -> (usize, usize) {
        let viewport = f32::from(self.tree_scroll.bounds().size.height);
        let shown = -f32::from(self.tree_scroll.offset().y);
        let first = (((shown - TREE_INSET) / TREE_ROW_H).floor().max(0.0) as usize)
            .min(len.saturating_sub(1));
        let last = (((shown + viewport - TREE_INSET) / TREE_ROW_H)
            .floor()
            .max(0.0) as usize)
            .min(len.saturating_sub(1));
        (first, last)
    }

    /// Space: a file is selected and opened, a folder opens or closes.
    fn tree_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.tree_cursor_row() else {
            return;
        };
        if row.is_folder {
            self.toggle_folder(&row.id, cx);
        } else {
            self.sel.select(&row.id);
            self.tree_activate_file(&row, window, cx);
        }
        cx.notify();
    }

    /// Cmd/Ctrl-Down: select the cursor row and open it (a folder is only selected).
    fn tree_select_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.tree_cursor_row() else {
            return;
        };
        self.sel.select(&row.id);
        if !row.is_folder {
            self.tree_activate_file(&row, window, cx);
        }
        cx.notify();
    }

    /// Opens a file in a tab when the tree opens that file type.
    fn tree_activate_file(&mut self, row: &tree::Row, window: &mut Window, cx: &mut Context<Self>) {
        if nav::tree_opens(&row.name, |id| self.extension_enabled(id)) {
            self.open_document(&row.id, Some(window), cx);
        }
    }

    /// Enter / F2 on the cursor row. Project roots cannot be renamed.
    fn tree_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.tree_cursor_row() else {
            return;
        };
        if row.is_root {
            return;
        }
        self.open_rename(&row.id, row.is_folder, Some(window), cx);
    }

    /// Backspace / Delete: the whole selection when several rows are selected,
    /// otherwise the row under the cursor.
    fn tree_delete(&mut self, cx: &mut Context<Self>) {
        if self.sel.len() > 1 {
            self.delete_selected(cx);
        } else if let Some(focus) = self.sel.focus().map(str::to_string) {
            self.delete_paths(vec![focus], cx);
        } else {
            self.delete_selected(cx);
        }
    }

    /// The folder `a` / `A` create in: the cursor row when it is an open folder,
    /// otherwise its parent; the first project when there is no cursor.
    fn tree_insert_dir(&self) -> Option<String> {
        match self.tree_cursor_row() {
            Some(row) if row.is_folder && row.is_open => Some(row.id),
            Some(row) => Some(paths::dirname_of(&row.id)),
            None => self.roots.first().cloned(),
        }
    }

    /// `*`: open every sibling folder of the cursor row, or close them all when
    /// the cursor row is open.
    fn tree_open_siblings(&mut self, cx: &mut Context<Self>) {
        let rows = self.tree_rows();
        let Some(index) = self
            .sel
            .focus()
            .and_then(|id| rows.iter().position(|row| row.id == id))
        else {
            return;
        };
        let depth = rows[index].depth;
        let opening = !rows[index].is_open;
        let mut start = index;
        while start > 0 && rows[start - 1].depth >= depth {
            start -= 1;
        }
        let mut end = index;
        while end + 1 < rows.len() && rows[end + 1].depth >= depth {
            end += 1;
        }
        let siblings: Vec<String> = rows[start..=end]
            .iter()
            .filter(|row| row.depth == depth && row.is_folder && row.is_open != opening)
            .map(|row| row.id.clone())
            .collect();
        for id in siblings {
            self.toggle_folder(&id, cx);
        }
        cx.notify();
    }

    /// Printable keys in the tree: `a` / `A` create, `*` opens siblings, and
    /// anything else jumps to the first row whose name starts with what was
    /// just typed (the buffer resets after 600 ms).
    fn tree_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return;
        }
        let Some(typed) = keystroke.key_char.as_deref() else {
            return;
        };
        let mut chars = typed.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else {
            return;
        };
        if ch.is_control() || ch == ' ' {
            return;
        }
        match ch {
            'a' | 'A' => {
                let dir = self.tree_insert_dir().unwrap_or_default();
                let action = if ch == 'a' {
                    MenuAction::NewFile(dir)
                } else {
                    MenuAction::NewFolder(dir)
                };
                self.run_menu(action, window, cx);
            }
            '*' => self.tree_open_siblings(cx),
            _ => {
                let now = Instant::now();
                if now.duration_since(self.type_ahead.1) > Duration::from_millis(600) {
                    self.type_ahead.0.clear();
                }
                self.type_ahead.0.extend(ch.to_lowercase());
                self.type_ahead.1 = now;
                let rows = self.tree_rows();
                let term = self.type_ahead.0.clone();
                if let Some(index) = rows
                    .iter()
                    .position(|row| row.name.to_lowercase().starts_with(&term))
                {
                    self.tree_focus_index(&rows, index, window, cx);
                    cx.notify();
                }
            }
        }
    }

    fn tree_up(&mut self, _: &TreeUp, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_nav(nav::TreeKey::Up, false, window, cx);
    }

    fn tree_down(&mut self, _: &TreeDown, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_nav(nav::TreeKey::Down, false, window, cx);
    }

    fn tree_left(&mut self, _: &TreeLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_nav(nav::TreeKey::Left, false, window, cx);
    }

    fn tree_right(&mut self, _: &TreeRight, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_nav(nav::TreeKey::Right, false, window, cx);
    }

    fn tree_select_up(&mut self, _: &TreeSelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_nav(nav::TreeKey::Up, true, window, cx);
    }

    fn tree_select_down(
        &mut self,
        _: &TreeSelectDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tree_nav(nav::TreeKey::Down, true, window, cx);
    }

    fn tree_select_focused_action(
        &mut self,
        _: &TreeSelectFocused,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tree_select_focused(window, cx);
    }

    fn tree_select_all(&mut self, _: &TreeSelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let ids = self.tree_row_ids();
        self.sel.select_all(&ids);
        if let Some(last) = ids.len().checked_sub(1) {
            self.scroll_tree_to(last);
        }
        cx.notify();
    }

    fn tree_toggle_action(&mut self, _: &TreeToggle, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_toggle(window, cx);
    }

    fn tree_first(&mut self, _: &TreeFirst, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.tree_rows();
        self.tree_focus_index(&rows, 0, window, cx);
        cx.notify();
    }

    fn tree_last(&mut self, _: &TreeLast, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.tree_rows();
        if let Some(last) = rows.len().checked_sub(1) {
            self.tree_focus_index(&rows, last, window, cx);
        }
        cx.notify();
    }

    fn tree_page(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.tree_rows();
        if rows.is_empty() {
            return;
        }
        let (start, stop) = self.tree_visible_range(rows.len());
        let current = self
            .sel
            .focus()
            .and_then(|id| rows.iter().position(|row| row.id == id))
            .unwrap_or(0);
        let target = nav::page_target(current, start, stop, rows.len(), up);
        self.tree_focus_index(&rows, target, window, cx);
        cx.notify();
    }

    fn tree_page_up(&mut self, _: &TreePageUp, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_page(true, window, cx);
    }

    fn tree_page_down(&mut self, _: &TreePageDown, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_page(false, window, cx);
    }

    fn tree_rename_action(&mut self, _: &TreeRename, window: &mut Window, cx: &mut Context<Self>) {
        self.tree_rename(window, cx);
    }

    fn tree_delete_action(&mut self, _: &TreeDelete, _: &mut Window, cx: &mut Context<Self>) {
        self.tree_delete(cx);
    }

    // ---- sidebar drag and drop ---------------------------------------------

    /// Opens a folder in the tree (loading its children first) if it is closed.
    fn open_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.open_folders.contains(id) {
            self.toggle_folder(id, cx);
        }
    }

    /// The pointer moved with rows in hand: work out where they would land
    /// (`tree_dnd::compute_drop`) and keep the highlight or line in step.
    fn on_tree_drag_move(&mut self, event: &DragMoveEvent<DragPath>, cx: &mut Context<Self>) {
        let position = event.event.position;
        let bounds = event.bounds;
        let before = self.drop_target.clone();
        if !bounds.contains(&position) {
            self.drop_target = None;
            if before.is_some() {
                cx.notify();
            }
            return;
        }

        // Near the top or bottom edge the list scrolls under the drag.
        const EDGE: f32 = 28.0;
        let from_top = f32::from(position.y - bounds.origin.y);
        let from_bottom = f32::from(bounds.bottom() - position.y);
        let step = if from_top < EDGE {
            (EDGE - from_top) / EDGE * 10.0
        } else if from_bottom < EDGE {
            -(EDGE - from_bottom) / EDGE * 10.0
        } else {
            0.0
        };
        if step != 0.0 {
            let offset = self.tree_scroll.offset();
            let max = f32::from(self.tree_scroll.max_offset().y);
            let y = (f32::from(offset.y) + step).clamp(-max, 0.0);
            self.tree_scroll.set_offset(gpui::point(offset.x, px(y)));
        }

        let rows = self.tree_rows();
        let shapes: Vec<tree_dnd::RowShape> = rows
            .iter()
            .map(|row| tree_dnd::RowShape {
                depth: row.depth,
                is_folder: row.is_folder,
                is_open: row.is_open,
            })
            .collect();
        let content_y = from_top - f32::from(self.tree_scroll.offset().y) - TREE_INSET;
        let (hovered, y) = if shapes.is_empty() || content_y < 0.0 {
            (Some(0), 0.0)
        } else {
            let index = (content_y / TREE_ROW_H) as usize;
            if index >= shapes.len() {
                (None, 0.0)
            } else {
                (Some(index), content_y - index as f32 * TREE_ROW_H)
            }
        };
        let x = f32::from(position.x - bounds.origin.x) - TREE_CONTENT_LEFT;
        let computed = tree_dnd::compute_drop(&shapes, hovered, y, TREE_ROW_H, x, TREE_INDENT);

        let dragged = &event.drag(cx).paths;
        // A highlighted folder only counts when something would move into it; a
        // line between rows also counts for rows already in that folder (a reorder).
        let into = matches!(computed.cursor, tree_dnd::Cursor::Highlight(_));
        self.drop_target = computed
            .parent
            .map(|row| rows[row].id.clone())
            .filter(|parent| {
                dragged.iter().any(|src| {
                    if into {
                        paths::can_move_into(src, parent)
                    } else {
                        paths::can_drop_into(src, parent)
                    }
                })
            })
            .map(|parent| DropTarget {
                parent,
                index: computed.index,
                cursor: computed.cursor,
            });
        if self.drop_target != before {
            cx.notify();
        }
    }

    /// The rows were released over the tree: move them into the folder the
    /// pointer last pointed at, and open that folder.
    fn drop_on_tree(&mut self, dragged: &DragPath, cx: &mut Context<Self>) {
        self.drag_ids.clear();
        let Some(target) = self.drop_target.take() else {
            cx.notify();
            return;
        };
        self.move_into(&dragged.paths, &target.parent, target.index, cx);
        self.open_folder(&target.parent, cx);
    }

    /// Cmd-G / Cmd-Shift-G and Shift-Enter in the query: step the open find
    /// bar. With no bar open the key falls through to the focused view.
    fn find_next_action(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_some() {
            self.step_find(1, cx);
        } else {
            cx.propagate();
        }
    }

    /// Shift-Enter: the previous match, or Replace All from the replace field
    /// (`SearchBar.tsx`). With no bar open the key falls through to the editor.
    fn find_prev_action(&mut self, _: &FindPrev, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref() else {
            cx.propagate();
            return;
        };
        if find.replace.read(cx).focus_handle(cx).is_focused(window) {
            self.replace_all(cx);
        } else {
            self.step_find(-1, cx);
        }
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let selected: Vec<String> = self.sel.ids().iter().cloned().collect();
        self.delete_paths(selected, cx);
    }

    /// Asks before deleting `candidates` (files and folders, nested ones folded into
    /// their folder). Project roots are closed, never deleted from disk.
    fn delete_paths(&mut self, candidates: Vec<String>, cx: &mut Context<Self>) {
        let paths: Vec<String> = paths::top_level(
            &candidates
                .iter()
                .filter(|path| !self.roots.iter().any(|root| root == *path))
                .filter(|path| tree::find_tree_node(&self.tree, path).is_some())
                .cloned()
                .collect::<Vec<_>>(),
        );
        if paths.is_empty() {
            return;
        }
        let is_folder = paths.len() == 1
            && tree::find_tree_node(&self.tree, &paths[0])
                .map(|node| node.is_folder)
                .unwrap_or(false);
        self.dialog_error = None;
        self.focus_modal = true;
        self.modal = Some(Modal::Delete { paths, is_folder });
        cx.notify();
    }

    fn creation_dir(&self) -> Option<String> {
        if let Some(tab) = self.active_tab() {
            let dir = paths::dirname_of(&tab.path);
            if Path::new(&dir).is_dir() {
                return Some(dir);
            }
        }
        self.default_folder
            .clone()
            .filter(|dir| !dir.is_empty())
            .or_else(|| self.roots.first().cloned())
    }

    fn new_file_in(&mut self, dir: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !Path::new(dir).is_dir() {
            self.error = Some("That folder is no longer there.".into());
            cx.notify();
            return;
        }
        let path = paths::free_path(dir, "Untitled.md", "");
        if let Err(err) = tree::create_file(&path) {
            self.error = Some(err.into());
            cx.notify();
            return;
        }
        self.refresh_tree(cx);
        self.reveal_dir(dir);
        self.open_document(&path, Some(window), cx);
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.creation_dir() else {
            self.error = Some("Open a folder first.".into());
            cx.notify();
            return;
        };
        self.new_file_in(&dir, window, cx);
    }

    fn new_folder_in(&mut self, dir: &str, cx: &mut Context<Self>) {
        if !Path::new(dir).is_dir() {
            self.error = Some("That folder is no longer there.".into());
            cx.notify();
            return;
        }
        let theme_name = self.theme_name.clone();
        let input = cx.new(|cx| {
            let mut editor = Editor::new(true, cx)
                .with_placeholder("folder-name")
                .with_padding(8.0, 5.0);
            editor.theme_name = theme_name;
            editor
        });
        let this = cx.entity();
        let for_submit = this.clone();
        let for_cancel = this.clone();
        let for_change = this.clone();
        input.update(cx, |editor, _| {
            editor.on_change = Some(Box::new(move |_text: &str, cx: &mut App| {
                // The hint under the field reads the text on the next render.
                let this = for_change.clone();
                cx.defer(move |cx| {
                    this.update(cx, |_, cx| cx.notify());
                });
            }));
            editor.on_submit = Some(Box::new(move |cx| {
                let this = for_submit.clone();
                cx.defer(move |cx| {
                    this.update(cx, |this, cx| this.submit_new_folder(cx));
                });
            }));
            editor.on_cancel = Some(Box::new(move |cx| {
                let this = for_cancel.clone();
                cx.defer(move |cx| {
                    this.update(cx, |this, cx| {
                        this.close_modal();
                        this.refocus_editor = true;
                        cx.notify();
                    });
                });
            }));
        });
        self.dialog_error = None;
        self.focus_modal = true;
        self.modal = Some(Modal::NewFolder {
            dir: dir.to_string(),
            input,
        });
        cx.notify();
    }

    fn submit_new_folder(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::NewFolder { dir, input }) = self.modal.clone() else {
            return;
        };
        let name = input.read(cx).text().trim().to_string();
        // Enter on an empty box does nothing: the Create button stays disabled
        // until there is a name, and an empty box is not an error to report.
        if name.is_empty() {
            return;
        }
        if let Some(reason) = paths::invalid_name_reason(&name) {
            self.dialog_error = Some(reason.into());
            cx.notify();
            return;
        }
        let path = paths::display_join(&dir, &name);
        match tree::create_folder(&path) {
            Ok(()) => {
                self.modal = None;
                self.dialog_error = None;
                self.error = None;
                self.refresh_tree(cx);
                self.reveal_dir(&dir);
                self.refocus_editor = true;
                self.persist();
                cx.notify();
            }
            Err(err) => {
                self.dialog_error = Some(err.into());
                cx.notify();
            }
        }
    }

    fn new_folder(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.creation_dir() else {
            self.error = Some("Open a folder first.".into());
            cx.notify();
            return;
        };
        self.new_folder_in(&dir, cx);
    }

    /// Applies the manual folder order to the loaded tree.
    fn apply_folder_order(&mut self) {
        if !self.folder_order.is_empty() {
            tree::apply_order(&mut self.tree, &self.folder_order);
        }
    }

    /// The entries of a loaded folder as the sidebar shows them.
    fn child_names(&self, dir: &str) -> Vec<String> {
        tree::find_tree_node(&self.tree, dir)
            .and_then(|node| node.children.as_ref())
            .map(|children| children.iter().map(|node| node.name.clone()).collect())
            .unwrap_or_default()
    }

    fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        if self.roots.is_empty() {
            return;
        }
        let mut loaded = BTreeSet::new();
        tree::loaded_folder_ids(&self.tree, &mut loaded);
        loaded.extend(self.open_folders.iter().cloned());
        let mut next = Vec::new();
        for root in self.roots.clone() {
            match tree::read_project_node(&root, &loaded) {
                Ok(node) => next.push(node),
                Err(err) => {
                    self.error = Some(err.into());
                    if let Some(old) = self.tree.iter().find(|node| node.id == root) {
                        next.push(old.clone());
                    }
                }
            }
        }
        self.tree = next;
        self.apply_folder_order();
        cx.notify();
    }

    fn toggle_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.open_folders.remove(id) {
            self.persist();
            cx.notify();
            return;
        }
        if tree::find_tree_node(&self.tree, id)
            .map(|node| node.is_unloaded())
            .unwrap_or(false)
        {
            match tree::read_children(id) {
                Ok(children) => {
                    tree::set_children(&mut self.tree, id, children);
                    self.apply_folder_order();
                }
                Err(err) => {
                    self.error = Some(err.into());
                    cx.notify();
                    return;
                }
            }
        }
        self.open_folders.insert(id.to_string());
        self.persist();
        cx.notify();
    }

    /// Opens every folder between a project root and `dir`, reading the ones
    /// that have not been read yet, so a new or moved file is visible.
    fn reveal_dir(&mut self, dir: &str) {
        let Some(root) = self
            .roots
            .iter()
            .find(|root| paths::is_under(dir, root))
            .cloned()
        else {
            return;
        };
        let mut chain = vec![dir.to_string()];
        let mut current = dir.to_string();
        while current != root {
            let parent = paths::dirname_of(&current);
            if parent == current || !paths::is_under(&parent, &root) {
                break;
            }
            chain.push(parent.clone());
            current = parent;
        }
        for id in chain.into_iter().rev() {
            if tree::find_tree_node(&self.tree, &id)
                .map(|node| node.is_unloaded())
                .unwrap_or(false)
            {
                if let Ok(children) = tree::read_children(&id) {
                    tree::set_children(&mut self.tree, &id, children);
                    self.apply_folder_order();
                }
            }
            self.open_folders.insert(id);
        }
    }

    fn add_folder(&mut self, dir: String, cx: &mut Context<Self>) {
        self.welcome = false;
        if self.roots.iter().any(|root| root == &dir) {
            self.open_folders.insert(dir);
            self.persist();
            cx.notify();
            return;
        }
        match tree::read_project_node(&dir, &BTreeSet::new()) {
            Ok(node) => {
                self.roots.push(dir.clone());
                self.tree.push(node);
                self.open_folders.insert(dir.clone());
                if self.default_folder.is_none() {
                    self.default_folder = Some(dir);
                }
                self.error = None;
                self.persist();
                cx.notify();
            }
            Err(err) => {
                self.error = Some(err.into());
                cx.notify();
            }
        }
    }

    fn close_project(&mut self, dir: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .tabs
            .iter()
            .any(|tab| tab.dirty && paths::is_under(&tab.path, dir))
        {
            self.error = Some("Save or close the edited files in this folder first.".into());
            cx.notify();
            return;
        }
        self.roots.retain(|root| root != dir);
        self.tree.retain(|node| node.id != dir);
        self.open_folders.retain(|id| !paths::is_under(id, dir));
        let remove: Vec<String> = self
            .tabs
            .iter()
            .filter(|tab| paths::is_under(&tab.path, dir))
            .map(|tab| tab.path.clone())
            .collect();
        for path in remove {
            self.close_tab_now(&path, window, cx);
        }
        self.persist();
        cx.notify();
    }

    fn pick_folder(&mut self, cx: &mut Context<Self>, as_default: bool) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open a folder".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    let dir = path.to_string_lossy().into_owned();
                    this.update(cx, |this, cx| {
                        if as_default {
                            this.default_folder = Some(dir.clone());
                        }
                        this.add_folder(dir, cx);
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn pick_file(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open a file".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    let path = path.to_string_lossy().into_owned();
                    this.update(cx, |this, cx| this.open_document(&path, None, cx))
                        .ok();
                }
            }
        })
        .detach();
    }

    // ---- find and replace ----------------------------------------------

    fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Only a text editor can be searched. The JSON tree, JSON table and CSV
        // table show no text, so the bar is hidden there.
        if self.active_searchable(cx).is_none() {
            return;
        }
        let theme_name = self.theme_name.clone();
        if self.find.is_none() {
            let this = cx.entity();
            let query = cx.new(|cx| {
                Editor::new(true, cx)
                    .with_placeholder("Find")
                    .with_padding(8.0, 5.0)
            });
            let replace_input = cx.new(|cx| {
                Editor::new(true, cx)
                    .with_placeholder("Replace with")
                    .with_padding(8.0, 5.0)
            });

            let for_change = this.clone();
            let for_submit = this.clone();
            let for_cancel = this.clone();
            query.update(cx, |editor, _| {
                editor.theme_name = theme_name.clone();
                editor.on_change = Some(Box::new(move |text, cx| {
                    let text = text.to_string();
                    for_change.update(cx, |this, cx| {
                        if let Some(find) = this.find.as_mut() {
                            find.query_text = text;
                            find.dirty = true;
                            find.index = 0;
                        }
                        this.refresh_find(cx);
                        cx.notify();
                    });
                }));
                editor.on_submit = Some(Box::new(move |cx| {
                    for_submit.update(cx, |this, cx| this.step_find(1, cx));
                }));
                editor.on_cancel = Some(Box::new(move |cx| {
                    // Tearing the find bar down drops this very input, so wait
                    // until the editor has finished dispatching the key.
                    let this = for_cancel.clone();
                    cx.defer(move |cx| {
                        this.update(cx, |this, cx| this.close_find(None, cx));
                    });
                }));
            });

            let for_change = this.clone();
            let for_submit = this.clone();
            let for_cancel = this.clone();
            replace_input.update(cx, |editor, _| {
                editor.theme_name = theme_name.clone();
                editor.on_change = Some(Box::new(move |text, cx| {
                    let text = text.to_string();
                    for_change.update(cx, |this, cx| {
                        if let Some(find) = this.find.as_mut() {
                            find.replace_text = text;
                        }
                        cx.notify();
                    });
                }));
                editor.on_submit = Some(Box::new(move |cx| {
                    for_submit.update(cx, |this, cx| this.replace_current(cx));
                }));
                editor.on_cancel = Some(Box::new(move |cx| {
                    let this = for_cancel.clone();
                    cx.defer(move |cx| {
                        this.update(cx, |this, cx| this.close_find(None, cx));
                    });
                }));
            });

            self.find = Some(FindState {
                query_text: String::new(),
                query,
                replace_text: String::new(),
                replace: replace_input,
                show_replace: replace,
                matches: Vec::new(),
                index: 0,
                dirty: false,
            });
        } else if let Some(find) = self.find.as_mut() {
            find.show_replace = replace;
        }
        self.find.as_mut().unwrap().dirty = true;
        self.refresh_find(cx);
        let handle = self.find.as_ref().unwrap().query.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn close_find(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.find = None;
        if let Some(target) = self.active_searchable(cx) {
            target.set_search(Vec::new(), None, cx);
        }
        match window {
            Some(window) => self.focus_editor(window, cx),
            None => self.refocus_editor = true,
        }
        cx.notify();
    }

    fn refresh_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        if !find.dirty {
            return;
        }
        let query = find.query_text.clone();
        let matches = match self.active_searchable(cx) {
            Some(target) if !query.is_empty() => target.find_ranges(&query, cx),
            _ => Vec::new(),
        };
        let find = self.find.as_mut().unwrap();
        find.dirty = false;
        find.matches = matches;
        if find.index >= find.matches.len() {
            find.index = 0;
        }
        let active_range = find.matches.get(find.index).cloned();
        let matches = find.matches.clone();
        if let Some(target) = self.active_searchable(cx) {
            target.set_search(matches, active_range, cx);
        }
    }

    fn step_find(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.refresh_find(cx);
        // Step from the caret, not the old index: an edit or a click may have
        // moved it since the last match was shown.
        let caret = self
            .active_searchable(cx)
            .map(|target| target.selection(cx));
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.matches.is_empty() {
            return;
        }
        find.index = match caret {
            Some(caret) => nav::find_next_index(&find.matches, caret, delta),
            None => {
                let len = find.matches.len() as isize;
                ((find.index as isize + delta).rem_euclid(len)) as usize
            }
        };
        let find = self.find.as_ref().unwrap();
        let matches = find.matches.clone();
        let Some(range) = find.matches.get(find.index).cloned() else {
            return;
        };
        let active = Some(range.clone());
        if let Some(target) = self.active_searchable(cx) {
            target.select(range, cx);
            target.set_search(matches, active, cx);
        }
        cx.notify();
    }

    fn replace_current(&mut self, cx: &mut Context<Self>) {
        self.refresh_find(cx);
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let Some(range) = find.matches.get(find.index).cloned() else {
            return;
        };
        let replacement = find.replace_text.clone();
        if let Some(target) = self.active_searchable(cx) {
            target.replace_at(range, &replacement, cx);
        }
        if let Some(find) = self.find.as_mut() {
            find.dirty = true;
        }
        self.refresh_find(cx);
        cx.notify();
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let query = find.query_text.clone();
        let replacement = find.replace_text.clone();
        if let Some(target) = self.active_searchable(cx) {
            target.replace_all(&query, &replacement, cx);
        }
        if let Some(find) = self.find.as_mut() {
            find.dirty = true;
        }
        self.refresh_find(cx);
        cx.notify();
    }

    // ---- tabs, mode, clipboard, export ----------------------------------

    /// Cmd-E: moves the active tab to the next mode its view offers.
    fn toggle_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let Some(next) = view_kind::next_mode(tab.kind, &tab.mode) else {
            return;
        };
        self.set_mode(next, window, cx);
    }

    /// Switches the active tab to `mode`, one of the modes its view offers.
    fn set_mode(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.active_index() else {
            return;
        };
        let kind = self.tabs[index].kind;
        if self.tabs[index].mode == mode || !view_kind::modes(kind).contains(&mode) {
            return;
        }
        // Rich mode is a WYSIWYG editor over the same text. Both editors report
        // their edits to the tab, so the tab's content is the source of truth.
        let markdown = matches!(kind, ViewKind::Markdown { .. });
        let before = self.tabs[index].searchable(cx);
        if markdown && mode == "rich" {
            self.ensure_rich(index, cx);
        }
        // Viewers may refuse the switch (a CSV that does not parse, a JSON
        // that is not valid), so the tab keeps whatever the view settled on.
        let applied = match self.tabs[index].view.clone() {
            TabView::Text(_) => mode.to_string(),
            TabView::Csv(view) => {
                view.update(cx, |view, cx| {
                    view.select_mode(mode, Some(&mut *window), cx)
                });
                view.read(cx).mode().to_string()
            }
            TabView::Json(view) => {
                view.update(cx, |view, cx| view.set_mode(mode, cx));
                view.read(cx).mode().to_string()
            }
        };
        if markdown {
            let content = self.tabs[index].content.clone();
            if applied == "rich" {
                if let Some(rich) = self.tabs[index].rich.clone() {
                    rich.update(cx, |editor, cx| {
                        if editor.text() != content.as_str() {
                            editor.set_text(&content, cx);
                        }
                    });
                }
            } else if let TabView::Text(editor) = self.tabs[index].view.clone() {
                editor.update(cx, |editor, cx| {
                    if editor.text() != content.as_str() {
                        editor.set_text(&content, cx);
                    }
                });
            }
        }
        self.tabs[index].mode = applied;
        // Whatever view the mode lands on takes the keyboard, including the
        // JSON tree and CSV table; the hidden text editor must not keep it.
        self.focus_editor(window, cx);
        if self.find.is_some() {
            if let Some(old) = before {
                old.set_search(Vec::new(), None, cx);
            }
            if let Some(find) = self.find.as_mut() {
                find.dirty = true;
            }
            self.refresh_find(cx);
        }
        self.persist();
        cx.notify();
    }

    fn copy_markdown(&mut self, path: &str, cx: &mut Context<Self>) {
        let content = self
            .tabs
            .iter()
            .find(|tab| tab.path == path)
            .map(|tab| tab.content.clone())
            .or_else(|| tree::read_text_file(path).ok());
        match content {
            Some(content) => {
                cx.write_to_clipboard(ClipboardItem::new_string(content));
                self.error = None;
            }
            None => self.error = Some("Could not read that file.".into()),
        }
        cx.notify();
    }

    fn export_md(&mut self, path: &str, cx: &mut Context<Self>) {
        let content = self
            .tabs
            .iter()
            .find(|tab| tab.path == path)
            .map(|tab| tab.content.clone())
            .or_else(|| tree::read_text_file(path).ok());
        let Some(content) = content else {
            self.error = Some("Could not read that file.".into());
            cx.notify();
            return;
        };
        let dir = paths::dirname_of(path);
        let suggested = paths::with_extension(&paths::basename_of(path), ".md");
        let receiver = cx.prompt_for_new_path(Path::new(&dir), Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(target))) = receiver.await {
                let target = target.to_string_lossy().into_owned();
                match tree::write_text_file(&target, &content) {
                    Ok(()) => {
                        this.update(cx, |this, cx| {
                            this.error = None;
                            cx.notify();
                        })
                        .ok();
                    }
                    Err(err) => {
                        this.update(cx, |this, cx| {
                            this.error = Some(err.into());
                            cx.notify();
                        })
                        .ok();
                    }
                }
            }
        })
        .detach();
    }

    fn export_pdf(&mut self, path: &str, cx: &mut Context<Self>) {
        if !export_pdf::supports(path) {
            self.error = Some("PDF export works for markdown and text files.".into());
            cx.notify();
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.path == path) else {
            return;
        };
        let dir = paths::dirname_of(path);
        let suggested = export_pdf::suggested_file_name(&tab.title);
        let content = tab.content.clone();
        let source = std::path::PathBuf::from(path);
        let receiver = cx.prompt_for_new_path(Path::new(&dir), Some(&suggested));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(target))) = receiver.await else {
                return;
            };
            let name = paths::basename_of(&target.to_string_lossy());
            this.update(cx, |this, cx| {
                this.error = None;
                this.set_notice(format!("Exporting {name}…"), false, cx);
            })
            .ok();
            // Layout and font shaping take a while on long documents: keep them
            // off the UI thread, and report the outcome when they finish.
            let outcome = cx
                .background_executor()
                .spawn(async move { export_pdf::export(&content, &source, &target).map(|()| name) })
                .await;
            this.update(cx, |this, cx| match outcome {
                Ok(name) => this.set_notice(format!("Exported {name}"), true, cx),
                Err(err) => {
                    this.notice = None;
                    this.error = Some(err.into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows `text` in the notice bar. Timed notices clear themselves; untimed
    /// ones (work in progress) stay until the next notice replaces them.
    fn set_notice(&mut self, text: String, timed: bool, cx: &mut Context<Self>) {
        self.notice_tick += 1;
        let tick = self.notice_tick;
        self.notice = Some(text.into());
        cx.notify();
        if timed {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(4)).await;
                this.update(cx, |this, cx| {
                    if this.notice_tick == tick {
                        this.notice = None;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn toggle_extension(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.disabled_extensions.remove(id) {
            self.disabled_extensions.insert(id.to_string());
        }
        self.persist();
        cx.notify();
    }

    /// The OS default-app claims, read once per visit to Settings.
    fn default_app_claims(&mut self) -> DefaultApps {
        self.default_apps
            .get_or_insert_with(|| DefaultApps {
                claimed: DEFAULT_APPS.map(|(_, uti, _)| os::is_default_app_for(uti)),
                error: [None, None, None],
            })
            .clone()
    }

    fn make_default_app(&mut self, index: usize, cx: &mut Context<Self>) {
        let result = os::set_default_app_for(DEFAULT_APPS[index].1);
        let mut claims = self.default_app_claims();
        match result {
            Ok(()) => {
                // Windows only opened Settings: whether the user chose Zyplus is
                // read back from the registry. Elsewhere the claim has happened.
                claims.claimed[index] = os::is_default_app_for(DEFAULT_APPS[index].1)
                    || os::default_app_mode(platform::Os::current()) == os::DefaultAppMode::Claim;
                claims.error[index] = None;
            }
            Err(err) => claims.error[index] = Some(err.into()),
        }
        self.default_apps = Some(claims);
        cx.notify();
    }

    /// Opens Settings on `section`, re-reading the OS default-app claims.
    fn open_settings(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.dialog_error = None;
        self.default_apps = None;
        self.focus_modal = true;
        self.modal = Some(Modal::Settings { section });
        cx.notify();
    }

    // ---- updates ----------------------------------------------------------

    // There is no check at startup: the check only runs when the user asks
    // for it in Settings → About.

    /// Asks GitHub for the newest release. Nothing runs at startup: the check
    /// only starts from Settings → About. The result shows in About and the sidebar.
    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.update_status.busy() || self.update_status.installed_app().is_some() {
            return;
        }
        self.update_status = updater::Status::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { updater::check(VERSION) })
                .await;
            this.update(cx, |this, cx| {
                this.update_status.after_check(result);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs the one action the About panel shows for the current state.
    fn update_action(&mut self, cx: &mut Context<Self>) {
        match self.update_status.panel_view().action {
            Some(updater::Action::Check) => self.check_for_updates(cx),
            Some(updater::Action::Download) => self.download_update(cx),
            Some(updater::Action::Restart) => {
                if let Some(app) = self.update_status.installed_app().map(|p| p.to_path_buf()) {
                    // The helper starts only when the quit really happens, so a
                    // cancelled quit (unsaved tabs) leaves the app running.
                    updater::request_relaunch(app);
                    cx.defer(request_quit);
                }
            }
            Some(updater::Action::Reveal) => {
                let path = match &self.update_status {
                    updater::Status::Downloaded { path, .. } => Some(path.clone()),
                    updater::Status::Failed { file, .. } => file.clone(),
                    _ => None,
                };
                if let Some(path) = path {
                    self.reveal_update(&path, cx);
                }
            }
            None => {}
        }
    }

    /// Downloads, verifies, and on macOS app bundles installs the release on offer.
    /// Progress and the result come back over a channel and are applied here.
    fn download_update(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.update_status.begin_download() else {
            return;
        };
        let events = updater::start_update(info, VERSION);
        cx.notify();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let mut finished = false;
            let alive = this.update(cx, |this, cx| {
                let mut changed = false;
                loop {
                    match events.try_recv() {
                        Ok(event) => {
                            finished = matches!(event, updater::DownloadEvent::Finished(_));
                            this.update_status.apply(event);
                            changed = true;
                            if finished {
                                break;
                            }
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            this.update_status
                                .apply(updater::DownloadEvent::Finished(Err(updater::Failure {
                                    message: "The update stopped unexpectedly.".into(),
                                    file: None,
                                })));
                            finished = true;
                            changed = true;
                            break;
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
            });
            if alive.is_err() || finished {
                break;
            }
        })
        .detach();
    }

    fn reveal_update(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        if let Err(err) = updater::reveal_or_open(path) {
            self.error = Some(err.into());
            cx.notify();
        }
    }

    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        let any_untitled = self
            .tabs
            .iter()
            .any(|tab| tab.dirty && is_untitled(&tab.title));
        if !self.autosave && !any_untitled {
            return;
        }
        self.autosave_tick += 1;
        let tick = self.autosave_tick;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            this.update(cx, |this, cx| {
                if this.autosave_tick == tick {
                    this.autosave_dirty(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn autosave_dirty(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        let autosave = self.autosave;
        for tab in &mut self.tabs {
            if !tab.dirty {
                continue;
            }
            if !autosave && !is_untitled(&tab.title) {
                continue;
            }
            match tree::write_text_file(&tab.path, &tab.content) {
                Ok(()) => {
                    tab.saved = text_stats::Fingerprint::of(&tab.content);
                    tab.dirty = false;
                    changed = true;
                }
                Err(err) => {
                    // A failed autosave is logged, not shown.
                    // Quit and close still ask about the tab.
                    eprintln!("zyplus: autosave failed for {}: {err}", tab.path);
                    break;
                }
            }
        }
        if changed {
            self.error = None;
            self.persist();
            cx.notify();
        }
    }

    // ---- rename and delete ----------------------------------------------

    fn open_rename(
        &mut self,
        path: &str,
        is_folder: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let name = paths::basename_of(path);
        let theme_name = self.theme_name.clone();
        let input = cx.new(|cx| {
            let mut editor = Editor::new(true, cx)
                .with_placeholder("Name")
                .with_padding(8.0, 5.0);
            editor.set_text(&name, cx);
            editor.theme_name = theme_name;
            editor
        });
        let stem = if is_folder {
            name.len()
        } else {
            name.rfind('.').filter(|dot| *dot > 0).unwrap_or(name.len())
        };
        input.update(cx, |editor, cx| editor.select(0..stem, cx));
        let this = cx.entity();
        let for_submit = this.clone();
        let for_cancel = this.clone();
        let for_change = this.clone();
        input.update(cx, |editor, _| {
            editor.on_change = Some(Box::new(move |_text: &str, cx: &mut App| {
                let this = for_change.clone();
                cx.defer(move |cx| {
                    this.update(cx, |_, cx| cx.notify());
                });
            }));
            editor.on_submit = Some(Box::new(move |cx| {
                let this = for_submit.clone();
                cx.defer(move |cx| {
                    this.update(cx, |this, cx| this.submit_rename(cx));
                });
            }));
            editor.on_cancel = Some(Box::new(move |cx| {
                let this = for_cancel.clone();
                cx.defer(move |cx| {
                    this.update(cx, |this, cx| {
                        this.close_modal();
                        this.refocus_editor = true;
                        cx.notify();
                    });
                });
            }));
        });
        self.dialog_error = None;
        self.refocus_editor = false;
        self.modal = Some(Modal::Rename {
            path: path.to_string(),
            is_folder,
            input,
        });
        match window {
            Some(window) => self.focus_open_modal(window, cx),
            None => self.focus_modal = true,
        }
        cx.notify();
    }

    fn submit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Rename {
            path,
            is_folder,
            input,
        }) = self.modal.clone()
        else {
            return;
        };
        let name = input.read(cx).text().trim().to_string();
        if let Some(reason) = paths::invalid_name_reason(&name) {
            self.dialog_error = Some(reason.into());
            cx.notify();
            return;
        }
        let old_name = paths::basename_of(&path);
        if name == old_name {
            self.modal = None;
            self.dialog_error = None;
            self.refocus_editor = true;
            cx.notify();
            return;
        }
        let new_path = paths::display_join(&paths::dirname_of(&path), &name);
        match tree::rename_path(&path, &new_path) {
            Ok(()) => {
                let _ = is_folder;
                self.modal = None;
                self.refocus_editor = true;
                self.dialog_error = None;
                self.error = None;
                self.remap_paths(&path, &new_path, cx);
                self.refresh_tree(cx);
                self.persist();
            }
            Err(err) => {
                self.dialog_error = Some(err.into());
                cx.notify();
            }
        }
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Delete { paths: doomed, .. }) = self.modal.clone() else {
            return;
        };
        for target in &doomed {
            let is_folder = tree::find_tree_node(&self.tree, target)
                .map(|node| node.is_folder)
                .unwrap_or(true);
            if let Err(err) = tree::delete_path(target, is_folder) {
                self.dialog_error = Some(err.into());
                cx.notify();
                return;
            }
        }
        let first_gone = self
            .tree_rows()
            .iter()
            .position(|row| doomed.iter().any(|path| paths::is_under(&row.id, path)));
        let remove: Vec<String> = self
            .tabs
            .iter()
            .filter(|tab| doomed.iter().any(|path| paths::is_under(&tab.path, path)))
            .map(|tab| tab.path.clone())
            .collect();
        self.modal = None;
        for tab_path in remove {
            self.close_tab_now(&tab_path, window, cx);
        }
        self.open_folders
            .retain(|id| !doomed.iter().any(|path| paths::is_under(id, path)));
        self.sel.forget_under(&doomed);
        self.error = None;
        self.refresh_tree(cx);
        // The cursor lands on the row that took the deleted one's place.
        let rows = self.tree_rows();
        if let Some(index) = first_gone {
            if let Some(row) = rows.get(index.min(rows.len().saturating_sub(1))) {
                self.sel.set_focus(&row.id);
            }
        }
        self.persist();
    }

    // ---- menus ----------------------------------------------------------

    /// The sidebar row menu for a row.
    fn row_menu(&self, path: &str, is_folder: bool, is_root: bool) -> Vec<MenuItem> {
        row_menu_items(path, is_folder, is_root)
    }

    /// The tab's right-click menu.
    fn tab_menu(&self, path: &str) -> Vec<MenuItem> {
        let dirty = self.tabs.iter().any(|tab| tab.path == path && tab.dirty);
        tab_menu_items(path, dirty, paths::path_exists(path))
    }

    /// The ⋯ menu at the end of the tab bar, for the active document. Empty
    /// when no document is open (the button is hidden then).
    fn actions_menu(&self) -> Vec<MenuItem> {
        let Some(path) = self.active.as_deref() else {
            return Vec::new();
        };
        let dirty = self.tabs.iter().any(|tab| tab.path == path && tab.dirty);
        actions_menu_items(path, dirty, paths::path_exists(path))
    }

    /// Right-click on empty tree space.
    fn tree_area_menu(&self) -> Vec<MenuItem> {
        tree_area_items(self.roots.first().map(String::as_str))
    }

    fn open_menu(&mut self, x: f32, y: f32, items: Vec<MenuItem>, cx: &mut Context<Self>) {
        self.menu = Some(MenuState { x, y, items });
        cx.notify();
    }

    fn run_menu(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        match action {
            MenuAction::NewFile(dir) if dir.is_empty() => self.new_file(window, cx),
            MenuAction::NewFile(dir) => self.new_file_in(&dir, window, cx),
            MenuAction::NewFolder(dir) if dir.is_empty() => self.new_folder(cx),
            MenuAction::NewFolder(dir) => self.new_folder_in(&dir, cx),
            MenuAction::OpenFolder => self.pick_folder(cx, false),
            MenuAction::Rename(path, is_folder) => {
                self.open_rename(&path, is_folder, Some(window), cx)
            }
            MenuAction::Delete(path, is_folder) => {
                self.dialog_error = None;
                self.focus_modal = true;
                // Delete acts on the whole selection when the row is part of it.
                let paths = if self.sel.contains(&path) {
                    paths::top_level(&self.sel.ids().iter().cloned().collect::<Vec<_>>())
                } else {
                    vec![path]
                };
                self.modal = Some(Modal::Delete { paths, is_folder });
                cx.notify();
            }
            MenuAction::Duplicate(path) => match tree::duplicate_file(&path) {
                Ok(new_path) => {
                    self.refresh_tree(cx);
                    self.open_document(&new_path, Some(window), cx);
                }
                Err(err) => {
                    self.error = Some(err.into());
                    cx.notify();
                }
            },
            MenuAction::CopyPath(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path));
                cx.notify();
            }
            MenuAction::Reveal(path) => cx.reveal_path(Path::new(&path)),
            MenuAction::CloseProject(dir) => self.close_project(&dir, window, cx),
            MenuAction::Open(path) => self.open_document(&path, Some(window), cx),
            MenuAction::Save(path) => {
                self.save_path(&path, cx);
            }
            MenuAction::Close(path) => self.request_close(&path, window, cx),
            MenuAction::CloseOthers(path) => self.close_others(&path, window, cx),
            MenuAction::CloseAll => self.close_all(window, cx),
            MenuAction::CopyMarkdown(path) => self.copy_markdown(&path, cx),
            MenuAction::ExportMd(path) => self.export_md(&path, cx),
            MenuAction::ExportPdf(path) => self.export_pdf(&path, cx),
            MenuAction::Find => self.open_find(false, window, cx),
            MenuAction::PickFile => self.pick_file(cx),
        }
    }

    fn apply_theme(&mut self, name: &str, cx: &mut Context<Self>) {
        self.theme_name = name.to_string();
        for tab in &self.tabs {
            if let Some(rich) = &tab.rich {
                rich.update(cx, |editor, cx| editor.set_theme(name, cx));
            }
            match &tab.view {
                TabView::Text(editor) => editor.update(cx, |editor, cx| editor.set_theme(name, cx)),
                TabView::Csv(view) => view.update(cx, |view, cx| view.set_theme(name, cx)),
                TabView::Json(view) => view.update(cx, |view, cx| view.set_theme(name, cx)),
            }
        }
        if let Some(find) = &self.find {
            find.query
                .update(cx, |editor, cx| editor.set_theme(name, cx));
            find.replace
                .update(cx, |editor, cx| editor.set_theme(name, cx));
        }
        if let Some(Modal::Rename { input, .. }) = &self.modal {
            input.update(cx, |editor, cx| editor.set_theme(name, cx));
        }
        self.persist();
        cx.notify();
    }

    /// A slider, its percentage and a reset button, for one settings row.
    fn slider_control(
        &self,
        theme: &Theme,
        slider: Slider,
        percent: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, reset_id, track, frac) = match slider {
            Slider::GlassOpacity => (
                "glass-opacity-slider",
                "glass-opacity-reset",
                self.opacity_track.clone(),
                (self.glass_opacity - theme::GLASS_OPACITY_MIN)
                    / (theme::GLASS_OPACITY_MAX - theme::GLASS_OPACITY_MIN),
            ),
            Slider::TextSize => (
                "text-size-slider",
                "text-size-reset",
                self.zoom_track.clone(),
                (self.editor_zoom - rich_editor::ZOOM_MIN)
                    / (rich_editor::ZOOM_MAX - rich_editor::ZOOM_MIN),
            ),
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(slider_track(theme, id, frac, track).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.slider_drag = Some(slider);
                    this.drag_slider(slider, event.position.x, cx);
                }),
            ))
            .child(
                div()
                    .w(px(40.0))
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .child(percent),
            )
            .child(
                secondary_button(theme, reset_id, "Reset").on_click(cx.listener(
                    move |this, _, _, cx| match slider {
                        Slider::GlassOpacity => {
                            this.apply_glass_opacity(theme::GLASS_OPACITY_DEFAULT, cx)
                        }
                        Slider::TextSize => this.apply_editor_zoom(rich_editor::ZOOM_DEFAULT, cx),
                    },
                )),
            )
            .into_any_element()
    }

    fn apply_glass_opacity(&mut self, opacity: f32, cx: &mut Context<Self>) {
        let opacity = theme::clamp_glass_opacity(opacity);
        if (self.glass_opacity - opacity).abs() < f32::EPSILON {
            return;
        }
        self.glass_opacity = opacity;
        self.persist();
        cx.notify();
    }

    /// Moves the dragged settings slider to the pointer at window x `x`.
    fn drag_slider(&mut self, slider: Slider, x: Pixels, cx: &mut Context<Self>) {
        let (track, min, max) = match slider {
            Slider::GlassOpacity => (
                &self.opacity_track,
                theme::GLASS_OPACITY_MIN,
                theme::GLASS_OPACITY_MAX,
            ),
            Slider::TextSize => (
                &self.zoom_track,
                rich_editor::ZOOM_MIN,
                rich_editor::ZOOM_MAX,
            ),
        };
        let bounds = track.get();
        let value = slider_value(
            f32::from(x),
            f32::from(bounds.left()),
            f32::from(bounds.size.width),
            min,
            max,
        );
        match slider {
            Slider::GlassOpacity => self.apply_glass_opacity((value * 100.0).round() / 100.0, cx),
            // Text size moves in whole ZOOM_STEP (10%) notches.
            Slider::TextSize => self.apply_editor_zoom((value * 10.0).round() / 10.0, cx),
        }
    }

    fn apply_editor_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let zoom = rich_editor::clamp_zoom(zoom);
        if (self.editor_zoom - zoom).abs() < f32::EPSILON {
            return;
        }
        self.editor_zoom = zoom;
        for tab in &self.tabs {
            if let Some(rich) = &tab.rich {
                rich.update(cx, |editor, cx| editor.set_zoom(zoom, cx));
            }
            match &tab.view {
                TabView::Text(editor) => editor.update(cx, |editor, cx| editor.set_zoom(zoom, cx)),
                TabView::Csv(view) => view
                    .read(cx)
                    .text_editor()
                    .update(cx, |editor, cx| editor.set_zoom(zoom, cx)),
                TabView::Json(view) => view
                    .read(cx)
                    .text_editor()
                    .update(cx, |editor, cx| editor.set_zoom(zoom, cx)),
            }
        }
        self.persist();
        cx.notify();
    }

    #[cfg(debug_assertions)]
    pub(crate) fn editor_zoom(&self) -> f32 {
        self.editor_zoom
    }

    #[cfg(debug_assertions)]
    pub(crate) fn set_editor_zoom_for_test(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.apply_editor_zoom(zoom, cx);
    }

    // ---- actions -------------------------------------------------------

    fn zoom_in_action(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        let next = rich_editor::step_zoom(self.editor_zoom, rich_editor::ZOOM_STEP);
        self.apply_editor_zoom(next, cx);
    }

    fn zoom_out_action(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        let next = rich_editor::step_zoom(self.editor_zoom, -rich_editor::ZOOM_STEP);
        self.apply_editor_zoom(next, cx);
    }

    fn zoom_reset_action(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_editor_zoom(rich_editor::ZOOM_DEFAULT, cx);
    }

    fn save_action(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        self.save_active(cx);
    }

    fn export_md_action(&mut self, _: &ExportMd, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active.clone() {
            self.export_md(&path, cx);
        }
    }

    fn export_pdf_action(&mut self, _: &ExportPdf, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active.clone() {
            self.export_pdf(&path, cx);
        }
    }

    fn new_file_action(&mut self, _: &NewFile, window: &mut Window, cx: &mut Context<Self>) {
        self.new_file(window, cx);
    }

    fn new_folder_action(&mut self, _: &NewFolder, _: &mut Window, cx: &mut Context<Self>) {
        self.new_folder(cx);
    }

    fn close_tab_action(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.is_some() {
            self.modal = None;
            cx.notify();
            return;
        }
        if let Some(path) = self.active.clone() {
            self.request_close(&path, window, cx);
        }
    }

    fn close_overlay_action(
        &mut self,
        _: &CloseOverlay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(Some(window), cx);
    }

    /// Closes the topmost overlay: the menu, then a dialog, then the find bar.
    /// Returns whether anything was open. Used by Escape from the app and from
    /// the editors (`cancel_reporter`), so Escape works whichever has focus.
    fn close_overlay(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) -> bool {
        if self.fullscreen.is_some() {
            self.close_fullscreen(cx);
            if let Some(window) = window {
                self.focus_editor(window, cx);
            }
            return true;
        }
        if self.menu.is_some() {
            self.menu = None;
        } else if self.modal.is_some() {
            self.close_modal();
        } else if self.find.is_some() {
            self.close_find(window, cx);
            return true;
        } else if let Some(window) = window.filter(|w| self.tree_focus.is_focused(w)) {
            // Escape leaves the file tree for the editor.
            self.focus_editor(window, cx);
            return true;
        } else {
            return false;
        }
        match window {
            Some(window) => self.focus_editor(window, cx),
            None => self.refocus_editor = true,
        }
        cx.notify();
        true
    }

    /// Closes the dialog and abandons a quit that was waiting on it.
    fn close_modal(&mut self) {
        if matches!(self.modal, Some(Modal::Unsaved { .. })) {
            updater::cancel_relaunch();
        }
        self.modal = None;
        self.dialog_error = None;
        self.quitting = false;
    }

    fn delete_selection_action(
        &mut self,
        _: &DeleteSelection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_selected(cx);
    }

    fn toggle_sidebar_action(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_sidebar(cx);
    }

    /// Slides the sidebar open or shut (the width eases in `render`).
    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.sidebar_anim.set(
            if self.sidebar_collapsed { 0.0 } else { 1.0 },
            Instant::now(),
        );
        self.persist();
        cx.notify();
    }

    fn toggle_mode_action(&mut self, _: &ToggleMode, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mode(window, cx);
    }

    fn open_file_action(&mut self, _: &OpenFile, _: &mut Window, cx: &mut Context<Self>) {
        self.pick_file(cx);
    }

    fn open_folder_action(&mut self, _: &OpenFolder, _: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder(cx, false);
    }

    fn find_action(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(false, window, cx);
    }

    fn replace_action(&mut self, _: &Replace, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(true, window, cx);
    }

    fn settings_action(&mut self, _: &Settings, _: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(SettingsSection::General, cx);
    }

    fn about_action(&mut self, _: &ShowAbout, _: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(SettingsSection::About, cx);
    }

    fn shortcuts_action(&mut self, _: &Shortcuts, _: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(SettingsSection::Shortcuts, cx);
    }

    fn copy_markdown_action(&mut self, _: &CopyMarkdown, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active.clone() {
            self.copy_markdown(&path, cx);
        }
    }

    fn copy_path_action(&mut self, _: &CopyPath, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active.clone() {
            cx.write_to_clipboard(ClipboardItem::new_string(path));
            cx.notify();
        }
    }

    fn goto_tab(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Out of range does nothing; Cmd-9 is the last tab.
        let Some(index) = goto_index(self.tabs.len(), number) else {
            return;
        };
        self.active = Some(self.tabs[index].path.clone());
        self.focus_editor(window, cx);
        self.persist();
        cx.notify();
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_tab(1, window, cx);
    }

    fn prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_tab(-1, window, cx);
    }

    fn cycle_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.active_index() else {
            return;
        };
        let len = self.tabs.len() as isize;
        let next = (index as isize + delta).rem_euclid(len) as usize;
        self.active = Some(self.tabs[next].path.clone());
        self.focus_editor(window, cx);
        self.persist();
        cx.notify();
    }

    // ---- rendering -----------------------------------------------------

    fn render_welcome(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let folder = paths::default_folder_path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(theme.bg)
            .text_color(theme.fg)
            .child(
                gpui::svg()
                    .path(app_icon::LOGO_PATH)
                    .w(px(64.0))
                    .h(px(55.0))
                    .text_color(theme.fg),
            )
            .child(
                div()
                    .text_size(px(30.0))
                    .font_weight(FontWeight::BOLD)
                    .child("Zyplus"),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Welcome to Zyplus"),
            )
            .child(
                div()
                    .max_w(px(400.0))
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(
                        "Zyplus can organize your notes in a dedicated folder, or you \
                         can open existing files directly.",
                    ),
            )
            .child(
                div()
                    .px_3()
                    .py_1()
                    .rounded(px(6.0))
                    .bg(theme.surface)
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .child(folder),
            )
            .children(self.error.clone().map(|error| {
                div()
                    .text_size(px(11.0))
                    .text_color(theme.danger)
                    .child(error)
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        primary_button(
                            theme,
                            "welcome-create",
                            icon_label("folder-add", 18.0, theme.on_accent(), "Create folder"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.create_default_folder(cx))),
                    )
                    .child(
                        secondary_button(theme, "welcome-open-folder", "Open project")
                            .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx, false))),
                    )
                    .child(
                        secondary_button(theme, "welcome-open-file", "Open file")
                            .on_click(cx.listener(|this, _, _, cx| this.pick_file(cx))),
                    )
                    .child(
                        secondary_button(theme, "welcome-skip", "Skip")
                            .on_click(cx.listener(|this, _, _, cx| this.skip_welcome(cx))),
                    ),
            )
    }

    /// The logo that turns into the sidebar toggle on hover. It is drawn over
    /// the top-left of the window at a fixed spot, so it stays put while the
    /// sidebar slides open or shut beneath it.
    fn render_sidebar_toggle(
        &self,
        theme: &Theme,
        chrome: &window_chrome::Chrome,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let hover = self.toggle_hover.value(Instant::now());
        let size = window_chrome::SIDEBAR_TOGGLE_SIZE;
        div()
            .id("toggle-sidebar")
            .absolute()
            .top(px((window_chrome::TOP_BAR_HEIGHT - size) / 2.0))
            .left(px(chrome.sidebar_toggle_left()))
            .w(px(size))
            .h(px(size))
            .rounded_full()
            .cursor_pointer()
            .occlude()
            .bg(Rgba {
                a: theme.hover.a * hover,
                ..theme.hover
            })
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.toggle_hover
                    .set(if *hovered { 1.0 } else { 0.0 }, Instant::now());
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
            .child(
                gpui::svg()
                    .path(app_icon::LOGO_PATH)
                    .absolute()
                    .top(px((size - 14.0) / 2.0))
                    .left(px((size - window_chrome::SIDEBAR_LOGO_WIDTH) / 2.0))
                    .w(px(window_chrome::SIDEBAR_LOGO_WIDTH))
                    .h(px(14.0))
                    .opacity(1.0 - hover)
                    .text_color(theme.fg),
            )
            .child(
                app_icon::icon("sidebar-left", 16.0)
                    .absolute()
                    .top(px((size - 16.0) / 2.0))
                    .left(px((size - 16.0) / 2.0))
                    .opacity(hover)
                    .text_color(theme.fg),
            )
    }

    fn render_sidebar(
        &mut self,
        theme: &Theme,
        chrome: &window_chrome::Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        // A drag that ended without a drop (released elsewhere, Escape) leaves
        // nothing behind.
        if !cx.has_active_drag() && (!self.drag_ids.is_empty() || self.drop_target.is_some()) {
            self.drag_ids.clear();
            self.drop_target = None;
        }
        let rows = tree::visible_rows(&self.tree, &self.open_folders);
        let active = self.active.clone();
        let selected_rows: BTreeSet<String> = self.sel.ids().clone();
        let root_ids: BTreeSet<String> = self.roots.iter().cloned().collect();
        let focus_id = self.sel.focus().map(str::to_string);
        let tree_focused = self.tree_focus.is_focused(window);
        let dragging = self.drag_ids.clone();
        let highlight_row = match self.drop_target {
            Some(DropTarget {
                cursor: tree_dnd::Cursor::Highlight(row),
                ..
            }) => Some(row),
            _ => None,
        };
        let drop_line = match self.drop_target {
            Some(DropTarget {
                cursor: tree_dnd::Cursor::Line { row, level },
                ..
            }) => Some((row, level)),
            _ => None,
        };
        let weak = cx.entity().downgrade();

        let update_pill = self.update_status.pill_label().map(|label| {
            div()
                .id("update-pill")
                .px_2()
                .h(px(24.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .rounded_full()
                .bg(theme.accent_soft)
                .text_size(px(11.0))
                .text_color(theme.accent)
                .cursor_pointer()
                .on_click(
                    cx.listener(|this, _, _, cx| this.open_settings(SettingsSection::About, cx)),
                )
                .child(label)
        });

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pr_3()
            .h(px(window_chrome::TOP_BAR_HEIGHT))
            .flex_shrink_0()
            .when(chrome.os == platform::Os::Mac, |el| {
                el.window_control_area(WindowControlArea::Drag)
            })
            .child(
                window_chrome::drag_area(
                    div()
                        .flex_1()
                        .h_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w(px(0.0))
                        // Room for the logo / sidebar toggle, which is drawn over
                        // this spot by `render_sidebar_toggle`.
                        .pl(px(chrome.sidebar_left_pad()
                            + window_chrome::SIDEBAR_LOGO_WIDTH
                            + 8.0)),
                    chrome,
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted)
                        .child("ZYPLUS"),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .child(
                        icon_button(
                            theme,
                            "open-file",
                            app_icon::icon("file01", 16.0).text_color(theme.muted),
                            24.0,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.pick_file(cx))),
                    )
                    .child(
                        icon_button(
                            theme,
                            "open-folder",
                            app_icon::icon("folder-open", 16.0).text_color(theme.muted),
                            24.0,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx, false))),
                    )
                    .children(update_pill),
            );

        let actions_row = div()
            .flex()
            .flex_row()
            .gap_1()
            .px_2()
            .pt_2()
            .pb_2()
            .flex_shrink_0()
            .child(
                div()
                    .id("new-file")
                    .flex_1()
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.accent)
                    .text_color(theme.on_accent())
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(move |style| style.opacity(0.9))
                    .on_click(cx.listener(|this, _, window, cx| this.new_file(window, cx)))
                    .child(icon_label("file-add", 16.0, theme.on_accent(), "New File")),
            )
            .child(
                div()
                    .id("new-folder")
                    .w(px(28.0))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .text_color(theme.fg)
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover))
                    .on_click(cx.listener(|this, _, _, cx| this.new_folder(cx)))
                    .child(app_icon::icon("folder-add", 16.0).text_color(theme.fg)),
            );

        let body = if self.roots.is_empty() {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .px_4()
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child("No folder open"),
                )
                .child(
                    primary_button(
                        theme,
                        "sidebar-open-folder",
                        icon_label("folder-open", 18.0, theme.on_accent(), "Open Folder"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx, false))),
                )
                .child(
                    secondary_button(
                        theme,
                        "sidebar-open-file",
                        icon_label("file01", 16.0, theme.fg, "Open File"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.pick_file(cx))),
                )
                .into_any_element()
        } else {
            let scroll = div()
                .id("tree-scroll")
                .key_context("ZyplusTree")
                .track_focus(&self.tree_focus)
                .track_scroll(&self.tree_scroll)
                .on_action(cx.listener(Self::tree_up))
                .on_action(cx.listener(Self::tree_down))
                .on_action(cx.listener(Self::tree_left))
                .on_action(cx.listener(Self::tree_right))
                .on_action(cx.listener(Self::tree_select_up))
                .on_action(cx.listener(Self::tree_select_down))
                .on_action(cx.listener(Self::tree_select_focused_action))
                .on_action(cx.listener(Self::tree_select_all))
                .on_action(cx.listener(Self::tree_toggle_action))
                .on_action(cx.listener(Self::tree_first))
                .on_action(cx.listener(Self::tree_last))
                .on_action(cx.listener(Self::tree_page_up))
                .on_action(cx.listener(Self::tree_page_down))
                .on_action(cx.listener(Self::tree_rename_action))
                .on_action(cx.listener(Self::tree_delete_action))
                .on_key_down(cx.listener(Self::tree_key_down))
                // A click on empty space clears the selection (rows stop theirs).
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sel.deselect_all();
                    cx.notify();
                }))
                .on_drag_move(cx.listener(|this, event: &DragMoveEvent<DragPath>, _, cx| {
                    this.on_tree_drag_move(event, cx);
                }))
                .on_drop(cx.listener(|this, dragged: &DragPath, _, cx| {
                    this.drop_on_tree(dragged, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                        // Rows stop this event themselves, so it is the empty area here.
                        this.refocus_editor = false;
                        window.focus(&this.tree_focus, cx);
                        let items = this.tree_area_menu();
                        this.open_menu(
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                            items,
                            cx,
                        );
                    }),
                )
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .px_1()
                .py_1()
                .overflow_y_scroll()
                .children(rows.into_iter().enumerate().map(|(index, row)| {
                    let is_active = active.as_deref() == Some(row.id.as_str());
                    let is_selected = selected_rows.contains(&row.id);
                    let is_folder = row.is_folder;
                    let is_root = row.is_root;
                    let row_id = row.id.clone();
                    let is_focused = tree_focused && focus_id.as_deref() == Some(row.id.as_str());
                    let is_drop_target = highlight_row == Some(index);
                    let is_dragging = dragging.contains(&row.id);
                    let name = if row.is_root {
                        row.name.to_uppercase()
                    } else {
                        row.name.clone()
                    };
                    let glyph = if row.is_folder {
                        if row.is_open {
                            "folder-open"
                        } else {
                            "folder01"
                        }
                    } else if paths::is_markdown_file(&row.name) {
                        "file-text"
                    } else {
                        "file01"
                    };
                    let chevron = if row.is_open {
                        "arrow-down01"
                    } else {
                        "arrow-right01"
                    };
                    let group = SharedString::from(format!("tree-{}", row.id));
                    let text_color = if is_active {
                        theme.accent
                    } else if row.is_folder {
                        theme.muted
                    } else {
                        theme.fg
                    };
                    let hover_bg = theme.sidebar_hover;
                    let selected_bg = theme.sidebar_selected;
                    let accent_soft = theme.accent_soft;
                    let menu_path = row.id.clone();
                    let file_name = row.name.clone();
                    let new_file_dir = row.id.clone();
                    let new_folder_dir = row.id.clone();
                    let hover_group = group.clone();
                    let drop_bg = Rgba {
                        a: 0.30,
                        ..theme.accent
                    };
                    let focus_ring = Rgba {
                        a: if is_focused { 0.6 } else { 0.0 },
                        ..theme.accent
                    };
                    let enter_id = SharedString::from(format!("row-in-{}", row.id));
                    div()
                        .id(SharedString::from(format!("row-{}", row.id)))
                        .group(group)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .h(px(TREE_ROW_H))
                        .pl(px(7.0 + row.depth as f32 * TREE_INDENT))
                        .pr_1()
                        .border_1()
                        .border_color(focus_ring)
                        .rounded_full()
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .text_color(text_color)
                        .when(row.is_root, |el| el.font_weight(FontWeight::SEMIBOLD))
                        .when(is_active, |el| el.bg(accent_soft))
                        .when(is_selected && !is_active, |el| el.bg(selected_bg))
                        .when(!is_active, |el| el.hover(move |style| style.bg(hover_bg)))
                        .when(is_drop_target, |el| el.bg(drop_bg))
                        .when(is_dragging, |el| el.opacity(0.45))
                        .when(!is_root, |el| {
                            // Dragging a selected row drags the whole selection (without
                            // project roots, and without items already inside a dragged folder).
                            let drag_paths: Vec<String> = if is_selected && selected_rows.len() > 1
                            {
                                paths::top_level(
                                    &selected_rows
                                        .iter()
                                        .filter(|path| !root_ids.contains(*path))
                                        .cloned()
                                        .collect::<Vec<_>>(),
                                )
                            } else {
                                vec![row_id.clone()]
                            };
                            let ghost = if drag_paths.len() > 1 {
                                format!("{} items", drag_paths.len())
                            } else {
                                name.clone()
                            };
                            let ghost_theme = *theme;
                            let weak = weak.clone();
                            el.on_drag(
                                DragPath {
                                    paths: drag_paths,
                                    label: ghost,
                                },
                                move |drag: &DragPath, _offset, _window, cx| {
                                    let label = SharedString::from(drag.label.clone());
                                    let theme = ghost_theme;
                                    let ids: BTreeSet<String> =
                                        drag.paths.iter().cloned().collect();
                                    let _ = weak.update(cx, |this, cx| {
                                        this.drag_ids = ids;
                                        cx.notify();
                                    });
                                    cx.new(|_| DragGhost { label, theme })
                                },
                            )
                        })
                        .on_mouse_down(MouseButton::Left, {
                            cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                                // Selecting happens on click, so pressing a selected row
                                // to drag keeps the whole selection.
                                this.refocus_editor = false;
                                window.focus(&this.tree_focus, cx);
                            })
                        })
                        .on_click(
                            cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                                // The tree's own click (clear selection) is for empty space.
                                cx.stop_propagation();
                                let modifiers = match event {
                                    gpui::ClickEvent::Mouse(mouse) => mouse.down.modifiers,
                                    gpui::ClickEvent::Keyboard(_) | gpui::ClickEvent::Touch(_) => {
                                        gpui::Modifiers::default()
                                    }
                                };
                                this.refocus_editor = false;
                                if !this.click_row(&row_id, &modifiers, cx) {
                                    cx.notify();
                                    return;
                                }
                                let double = this.register_row_click(&row_id);
                                if is_folder {
                                    if double && !is_root {
                                        this.open_rename(&row_id, true, Some(window), cx);
                                    } else {
                                        this.toggle_folder(&row_id, cx);
                                    }
                                } else if double {
                                    this.open_rename(&row_id, false, Some(window), cx);
                                } else if nav::tree_opens(&file_name, |id| {
                                    this.extension_enabled(id)
                                }) {
                                    this.open_document(&row_id, Some(window), cx);
                                }
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                                // Stops the empty-area menu from opening over this one.
                                cx.stop_propagation();
                                this.refocus_editor = false;
                                window.focus(&this.tree_focus, cx);
                                if this.sel.contains(&menu_path) {
                                    this.sel.set_focus(&menu_path);
                                } else {
                                    this.sel.select(&menu_path);
                                }
                                let items = this.row_menu(&menu_path, is_folder, is_root);
                                this.open_menu(
                                    f32::from(event.position.x),
                                    f32::from(event.position.y),
                                    items,
                                    cx,
                                );
                            }),
                        )
                        .child(
                            div()
                                .w(px(14.0))
                                .h(px(14.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.6)
                                .children(
                                    row.is_folder.then(|| {
                                        app_icon::icon(chevron, 13.0).text_color(text_color)
                                    }),
                                ),
                        )
                        .child(
                            app_icon::icon(glyph, 16.0)
                                .text_color(text_color)
                                .opacity(0.7),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(name),
                        )
                        .when(row.is_folder, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_0p5()
                                    .opacity(0.0)
                                    .group_hover(hover_group, |style| style.opacity(1.0))
                                    .child(tree_action(
                                        theme,
                                        "new-file-here",
                                        new_file_dir.clone(),
                                        "file-add",
                                        MenuAction::NewFile(new_file_dir),
                                        cx,
                                    ))
                                    .child(tree_action(
                                        theme,
                                        "new-folder-here",
                                        new_folder_dir.clone(),
                                        "folder-add",
                                        MenuAction::NewFolder(new_folder_dir),
                                        cx,
                                    )),
                            )
                        })
                        .with_animation(enter_id, anim::enter(180), |el, t| el.opacity(t))
                        .into_any_element()
                }));

            // The line a drop between rows lands on, with the dot react-arborist draws.
            let line = drop_line.and_then(|(row, level)| {
                let viewport = f32::from(self.tree_scroll.bounds().size.height);
                let y =
                    TREE_INSET + row as f32 * TREE_ROW_H + f32::from(self.tree_scroll.offset().y);
                (y > -2.0 && y < viewport).then(|| {
                    div()
                        .absolute()
                        .top(px(y - 4.0))
                        .left(px(TREE_CONTENT_LEFT + level as f32 * TREE_INDENT))
                        .right(px(8.0))
                        .h(px(8.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(
                            div()
                                .w(px(8.0))
                                .h(px(8.0))
                                .flex_shrink_0()
                                .rounded_full()
                                .border_2()
                                .border_color(theme.accent),
                        )
                        .child(div().flex_1().h(px(2.0)).rounded(px(1.0)).bg(theme.accent))
                })
            });
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .child(scroll)
                .children(line)
                .into_any_element()
        };

        let footer = div()
            .flex_shrink_0()
            .mt_auto()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("sidebar-settings")
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_full()
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(theme.fg)
                    .hover(move |style| style.bg(theme.sidebar_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_settings(SettingsSection::General, cx)
                    }))
                    .child(app_icon::icon("settings01", 16.0).text_color(theme.fg))
                    .child("Settings"),
            );

        // The header sits on the window frame (it carries the drag area and the
        // traffic lights); everything under it is one rounded panel.
        div()
            .flex()
            .flex_col()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_shrink_0()
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .ml(px(PANEL_GAP))
                    .mr(px(PANEL_GAP / 2.0))
                    .mb(px(PANEL_GAP))
                    .overflow_hidden()
                    .rounded(px(PANEL_RADIUS))
                    .bg(theme.sidebar_panel_bg)
                    .child(actions_row)
                    .child(body)
                    .child(footer),
            )
    }

    fn render_tab_bar(
        &mut self,
        theme: &Theme,
        chrome: &window_chrome::Chrome,
        sidebar_width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let active_switch = self
            .active_tab()
            .filter(|tab| view_kind::modes(tab.kind).len() > 1)
            .map(|tab| (tab.kind, tab.mode.clone()));
        let tabs = self
            .tabs
            .iter()
            .map(|tab| {
                let is_active = self.active.as_deref() == Some(tab.path.as_str());
                let path = tab.path.clone();
                let close_path = tab.path.clone();
                let menu_path = tab.path.clone();
                let accent = theme.accent;
                let accent_soft = theme.accent_soft;
                let muted = theme.muted;
                let hover = theme.hover;
                let drag_path = tab.path.clone();
                let drag_title = tab.title.clone();
                let drop_path = tab.path.clone();
                let ghost_theme = *theme;
                let drop_group = SharedString::from(format!("tab-drop-{}", tab.path));
                div()
                    .id(SharedString::from(format!("tab-{}", tab.path)))
                    .group(drop_group.clone())
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(28.0))
                    .px_2()
                    .rounded_full()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(if is_active { accent } else { muted })
                    .when(is_active, |el| {
                        el.bg(accent_soft).font_weight(FontWeight::MEDIUM)
                    })
                    .when(!is_active, |el| el.hover(move |style| style.bg(hover)))
                    .on_drag(
                        DragTab {
                            path: drag_path,
                            title: drag_title,
                        },
                        move |drag: &DragTab, _offset, _window, cx| {
                            let label = SharedString::from(drag.title.clone());
                            let theme = ghost_theme;
                            cx.new(|_| DragGhost { label, theme })
                        },
                    )
                    .on_drop(cx.listener(move |this, dragged: &DragTab, _, cx| {
                        this.reorder_tab(&dragged.path, Some(&drop_path), cx);
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.active = Some(path.clone());
                        this.focus_editor(window, cx);
                        this.persist();
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            let items = this.tab_menu(&menu_path);
                            this.open_menu(
                                f32::from(event.position.x),
                                f32::from(event.position.y),
                                items,
                                cx,
                            );
                        }),
                    )
                    .child(
                        // Where the dragged tab will land: just before this one.
                        div()
                            .absolute()
                            .left(px(-3.0))
                            .top(px(4.0))
                            .w(px(2.0))
                            .h(px(20.0))
                            .rounded(px(1.0))
                            .bg(accent)
                            .opacity(0.0)
                            .group_drag_over::<DragTab>(drop_group, |style| style.opacity(1.0)),
                    )
                    .children(if tab.dirty {
                        Some(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .flex_shrink_0()
                                .bg(if is_active { accent } else { muted }),
                        )
                    } else {
                        None
                    })
                    .child(
                        div()
                            .max_w(px(180.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(tab.title.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("close-{}", tab.path)))
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .text_color(muted)
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.request_close(&close_path, window, cx);
                            }))
                            .child(app_icon::icon("cancel01", 13.0).text_color(muted)),
                    )
                    .with_animation(
                        SharedString::from(format!("tab-in-{}", tab.path)),
                        anim::enter(180),
                        |el, t| el.opacity(t),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        // Bring the active tab into view when it changes (Cmd-1…9, a new tab, a
        // click). Only a change scrolls: wheel scrolling away from it stays put.
        // Wait for the strip's first layout: a request made before it has bounds
        // would be applied against an empty viewport (session restore hits this).
        let laid_out = f32::from(self.tab_scroll.bounds().size.width) > 0.0;
        if laid_out && self.active != self.tab_scrolled_to {
            if let Some(index) = self
                .tabs
                .iter()
                .position(|tab| self.active.as_deref() == Some(tab.path.as_str()))
            {
                self.tab_scroll.scroll_to_item(index);
            }
            self.tab_scrolled_to = self.active.clone();
        }

        let close_entity = cx.entity().downgrade();
        let win_controls =
            window_chrome::window_controls(chrome, theme, "tabbar", move |window, cx| {
                let should_close = close_entity
                    .update(cx, |this, cx| {
                        let ok = this.confirm_quit(window, cx);
                        if !ok {
                            this.quitting = true;
                        }
                        ok
                    })
                    .unwrap_or(true);
                if should_close {
                    window.remove_window();
                }
            });
        // Clear of the logo / sidebar toggle while the sidebar is (nearly) shut.
        let bar_left_pad = chrome.tab_bar_left_pad(sidebar_width);

        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(window_chrome::TOP_BAR_HEIGHT))
            .flex_shrink_0()
            .when(chrome.os == platform::Os::Mac, |el| {
                el.window_control_area(WindowControlArea::Drag)
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .pl(px(bar_left_pad))
                    .pr_2()
                    .child(
                        div()
                            .id("tab-strip")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.tab_scroll)
                            .children(tabs)
                            .child(
                                // Empty strip after the last tab: dropping here moves the
                                // tab to the end, and dragging here moves the window on
                                // Windows / Linux CSD without interfering with tab clicks.
                                window_chrome::drag_area(
                                    div().flex_1().min_w(px(12.0)).h_full(),
                                    chrome,
                                )
                                .id("tab-strip-end")
                                .on_drop(cx.listener(
                                    |this, dragged: &DragTab, _, cx| {
                                        this.reorder_tab(&dragged.path, None, cx);
                                    },
                                )),
                            ),
                    )
                    // Pinned outside the scrolling strip, so it stays reachable with many tabs.
                    .child(
                        icon_button(
                            theme,
                            "tab-new-file",
                            app_icon::icon("plus-sign", 16.0).text_color(theme.muted),
                            26.0,
                        )
                        .flex_shrink_0()
                        .on_click(cx.listener(|this, _, window, cx| this.new_file(window, cx))),
                    )
                    .children(active_switch.map(|(kind, mode)| {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .children(view_kind::modes(kind).iter().map(|&option| {
                                mode_button(
                                    theme,
                                    mode_button_id(option),
                                    mode_icon(option),
                                    view_kind::mode_label(option),
                                    mode == option,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| this.set_mode(option, window, cx),
                                ))
                            }))
                    }))
                    .when(self.active.is_some(), |el| {
                        el.child(
                            div()
                                .id("tab-actions")
                                .w(px(28.0))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .flex_shrink_0()
                                .cursor_pointer()
                                .text_size(px(14.0))
                                .text_color(theme.muted)
                                .hover(move |style| style.bg(theme.hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                                        let items = this.actions_menu();
                                        this.open_menu(
                                            f32::from(event.position.x),
                                            f32::from(event.position.y),
                                            items,
                                            cx,
                                        );
                                    }),
                                )
                                .child(
                                    app_icon::icon("more-horizontal", 16.0).text_color(theme.muted),
                                ),
                        )
                    }),
            )
            .when(chrome.shows_window_controls(), |el| {
                // Keeps a guaranteed drag handle next to the caption buttons even
                // when the sidebar is collapsed and the tab strip overflows.
                el.child(window_chrome::drag_area(
                    div().w(px(12.0)).h_full().flex_shrink_0(),
                    chrome,
                ))
            })
            .children(win_controls)
    }

    fn render_find_bar(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let find = self.find.as_ref()?;
        let query = find.query.clone();
        let replace = find.replace.clone();
        let show_replace = find.show_replace;
        let index = find.index;
        let total = find.matches.len();
        let searchable = self.active_searchable(cx).is_some();
        let count = if find.query_text.is_empty() {
            String::new()
        } else if !searchable {
            "Text view only".to_string()
        } else if total == 0 {
            "0 results".to_string()
        } else {
            format!("{}/{}", index + 1, total)
        };

        let field = |input: Entity<Editor>, width: f32| {
            div()
                .h(px(28.0))
                .w(px(width))
                .flex_shrink_0()
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg)
                .overflow_hidden()
                .child(input)
        };

        let first_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(field(query, 220.0))
            .child(
                div()
                    .w(px(64.0))
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .child(count),
            )
            .child(
                icon_button(
                    theme,
                    "find-prev",
                    app_icon::icon("arrow-up01", 15.0).text_color(theme.muted),
                    28.0,
                )
                .on_click(cx.listener(|this, _, _, cx| this.step_find(-1, cx))),
            )
            .child(
                icon_button(
                    theme,
                    "find-next",
                    app_icon::icon("arrow-down01", 15.0).text_color(theme.muted),
                    28.0,
                )
                .on_click(cx.listener(|this, _, _, cx| this.step_find(1, cx))),
            )
            .child(
                icon_button(
                    theme,
                    "find-toggle-replace",
                    // Turn the chevron to point down while the replace row is open.
                    app_icon::icon("arrow-right01", 15.0)
                        .text_color(theme.muted)
                        .with_transformation(gpui::Transformation::rotate(gpui::radians(
                            if show_replace {
                                std::f32::consts::FRAC_PI_2
                            } else {
                                0.0
                            },
                        ))),
                    28.0,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(find) = this.find.as_mut() {
                        find.show_replace = !find.show_replace;
                    }
                    cx.notify();
                })),
            )
            .child(div().flex_1())
            .child(
                icon_button(
                    theme,
                    "find-close",
                    app_icon::icon("cancel01", 15.0).text_color(theme.muted),
                    28.0,
                )
                .on_click(cx.listener(|this, _, window, cx| this.close_find(Some(window), cx))),
            );

        let second_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(field(replace, 220.0))
            .child(
                toolbar_button(theme, "replace-one", "Replace")
                    .on_click(cx.listener(|this, _, _, cx| this.replace_current(cx))),
            )
            .child(
                toolbar_button(theme, "replace-all", "Replace All")
                    .on_click(cx.listener(|this, _, _, cx| this.replace_all(cx))),
            )
            .child(div().flex_1());

        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flex_shrink_0()
                .px_3()
                .py_2()
                .bg(theme.surface)
                .when(theme.glass, |el| {
                    el.rounded_tl(px(PANEL_RADIUS)).rounded_tr(px(PANEL_RADIUS))
                })
                .border_b_1()
                .border_color(theme.border)
                .child(first_row)
                .when(show_replace, |el| el.child(second_row)),
        )
    }

    fn render_status(
        &mut self,
        theme: &Theme,
        path: String,
        dirty: bool,
        kind: ViewKind,
        mode: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let switchable = view_kind::modes(kind).len() > 1;
        // Markdown reads as Rich or Markdown (a .txt file reads as plain text);
        // other views name their mode, or the language of a code file.
        let (toggle_label, toggle_lit) = match kind {
            ViewKind::Markdown { language } => {
                let rich = mode == "rich";
                let plain = if language.is_none() {
                    "Plain text"
                } else {
                    "Markdown"
                };
                (if rich { "Rich" } else { plain }, rich)
            }
            ViewKind::Text { language } => (view_kind::language_label(language), true),
            _ => (view_kind::mode_label(&mode), true),
        };
        let words = self.active_tab().map(|tab| tab.words).unwrap_or(0);
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .h(px(26.0))
            .flex_shrink_0()
            .px_3()
            .bg(theme.surface)
            .when(theme.glass, |el| {
                el.rounded_bl(px(PANEL_RADIUS)).rounded_br(px(PANEL_RADIUS))
            })
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(11.0))
            .text_color(theme.muted)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(path),
            )
            .children(switchable.then(|| {
                div()
                    .id("mode-toggle")
                    .px_2()
                    .h(px(18.0))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .cursor_pointer()
                    .text_color(if toggle_lit {
                        theme.accent
                    } else {
                        theme.muted
                    })
                    .hover(move |style| style.bg(theme.hover))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_mode(window, cx)))
                    .child(toggle_label)
            }))
            .children((!switchable).then(|| div().flex_shrink_0().child(toggle_label)))
            .child(div().flex_shrink_0().child(format!("{words} words")))
            .child(
                div()
                    .flex_shrink_0()
                    .child(if dirty { "Edited" } else { "Saved" }),
            )
    }

    fn render_body(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(index) = self.active_index() else {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .when(!theme.glass, |el| el.bg(theme.bg))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg)
                        .child("Zyplus"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child("Open a folder and select a markdown file to start editing."),
                );
        };

        let (path, dirty, kind, mode, content, view) = {
            let tab = &self.tabs[index];
            (
                tab.path.clone(),
                tab.dirty,
                tab.kind,
                tab.mode.clone(),
                tab.content.clone(),
                tab.view.clone(),
            )
        };

        let find_bar = self.render_find_bar(theme, cx);
        let rich = matches!(kind, ViewKind::Markdown { .. }) && mode == "rich";
        let rich_view = if rich {
            self.ensure_rich(index, cx);
            let charts = self.extension_enabled("chart");
            let mermaid = self.extension_enabled("mermaid");
            let katex = self.extension_enabled("katex");
            if let Some(editor) = self.tabs[index].rich.clone() {
                editor.update(cx, |editor, cx| {
                    editor.set_charts_enabled(charts, cx);
                    editor.set_mermaid_enabled(mermaid, cx);
                    editor.set_katex_enabled(katex, cx);
                });
            }
            self.tabs[index].rich.clone()
        } else {
            None
        };
        let main = if let Some(rich_view) = rich_view {
            div()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(rich_view)
                .into_any_element()
        } else if rich {
            let charts = self.extension_enabled("chart");
            let mermaid = self.extension_enabled("mermaid");
            let katex = self.extension_enabled("katex");
            preview::render_preview(
                &content,
                std::path::Path::new(&path),
                theme,
                charts,
                mermaid,
                katex,
            )
            .into_any_element()
        } else {
            let child: AnyElement = match view {
                TabView::Text(editor) => editor.into_any_element(),
                TabView::Csv(view) => view.into_any_element(),
                TabView::Json(view) => view.into_any_element(),
            };
            div()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(child)
                .into_any_element()
        };
        let status = self.render_status(theme, path, dirty, kind, mode, cx);

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .children(find_bar)
            .child(main)
            .child(status)
    }

    fn render_menu(
        &mut self,
        theme: &Theme,
        viewport: gpui::Size<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let menu = self.menu.clone()?;
        // Keep the whole menu inside the window: flip up / slide left when it would spill.
        let height = menu.items.len() as f32 * 28.0 + 8.0;
        let (left, top) = clamp_menu(
            menu.x,
            menu.y,
            220.0,
            height,
            f32::from(viewport.width),
            f32::from(viewport.height),
        );
        let items = menu
            .items
            .iter()
            .map(|item| {
                let action = item.action.clone();
                let mut row = div()
                    .id(SharedString::from(format!("menu-{}", item.label)))
                    .h(px(28.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(12.0))
                    .text_color(if item.danger { theme.danger } else { theme.fg })
                    .children(item.icon.map(|icon| {
                        app_icon::icon(icon, 16.0).text_color(if item.danger {
                            theme.danger
                        } else {
                            theme.fg
                        })
                    }))
                    .child(item.label);
                if item.disabled {
                    row = row.opacity(0.4);
                } else {
                    row = row
                        .cursor_pointer()
                        .hover(move |style| style.bg(theme.hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.run_menu(action.clone(), window, cx);
                        }));
                }
                row.into_any_element()
            })
            .collect::<Vec<_>>();

        let panel = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(220.0))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            // The panel must hide the backdrop beneath it: otherwise a press on an
            // item also hits the backdrop, which closes the menu before the click
            // finishes and the item never runs.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .children(items)
            .with_animation("menu-in", anim::enter(130), move |el, t| {
                el.top(px(top - (1.0 - t) * 6.0)).opacity(t)
            });

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("menu-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        // Presses outside the menu only dismiss it, not the rows below.
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.menu = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                this.menu = None;
                                cx.notify();
                            }),
                        ),
                )
                .child(panel),
        )
    }

    fn render_modal(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.modal.clone()?;
        let card: Div = match modal {
            Modal::Rename {
                path,
                is_folder,
                input,
            } => {
                let what = if is_folder { "folder" } else { "file" };
                let typed = input.read(cx).text().to_string();
                let blocked = typed.trim().is_empty() || live_name_error(&typed).is_some();
                let shown: Option<SharedString> = live_name_error(&typed)
                    .map(SharedString::from)
                    .or_else(|| self.dialog_error.clone());
                div()
                    .flex()
                    .flex_col()
                    .w(px(420.0))
                    .p_4()
                    .gap_3()
                    .rounded(px(12.0))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation()
                    })
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child(format!("Rename {what}")),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(path.clone()),
                    )
                    .child(
                        div()
                            .h(px(32.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.bg)
                            .overflow_hidden()
                            .child(input),
                    )
                    .children(shown.clone().map(|error| {
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.danger)
                            .child(error)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(secondary_button(theme, "rename-cancel", "Cancel").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.close_modal();
                                    this.refocus_editor = true;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                primary_button(theme, "rename-submit", "Rename")
                                    .when(blocked, |button| button.opacity(0.5))
                                    .when(!blocked, |button| {
                                        button.on_click(
                                            cx.listener(|this, _, _, cx| this.submit_rename(cx)),
                                        )
                                    }),
                            ),
                    )
            }
            Modal::NewFolder { dir, input } => {
                let typed = input.read(cx).text().to_string();
                let blocked = typed.trim().is_empty() || live_name_error(&typed).is_some();
                let shown: Option<SharedString> = live_name_error(&typed)
                    .map(SharedString::from)
                    .or_else(|| self.dialog_error.clone());
                div()
                    .flex()
                    .flex_col()
                    .w(px(420.0))
                    .p_4()
                    .gap_3()
                    .rounded(px(12.0))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation()
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(dialog_badge(
                                "folder-add",
                                32.0,
                                16.0,
                                theme.accent,
                                soft(theme.accent),
                            ))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child("New Folder"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(dir.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.muted)
                                    .child("Folder name"),
                            )
                            .child(
                                div()
                                    .h(px(32.0))
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.bg)
                                    .overflow_hidden()
                                    .child(input),
                            ),
                    )
                    .children(shown.clone().map(|error| {
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.danger)
                            .child(error)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                secondary_button(theme, "new-folder-cancel", "Cancel").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.close_modal();
                                        this.refocus_editor = true;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .child(
                                primary_button(theme, "new-folder-submit", "Create")
                                    .when(blocked, |button| button.opacity(0.5).cursor_default())
                                    .when(!blocked, |button| {
                                        button.on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.submit_new_folder(cx)
                                            }),
                                        )
                                    }),
                            ),
                    )
            }
            Modal::Delete { paths, is_folder } => {
                let _ = is_folder;
                // Title and body as in `FileTree.tsx`: "Delete <name>?" or "Delete N items?".
                let title = if paths.len() > 1 {
                    format!("Delete {} items?", paths.len())
                } else {
                    format!(
                        "Delete {}?",
                        paths
                            .first()
                            .map(|path| paths::basename_of(path))
                            .unwrap_or_default()
                    )
                };
                div()
                    .flex()
                    .flex_col()
                    .w(px(420.0))
                    .p_4()
                    .gap_3()
                    .rounded(px(12.0))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation()
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(dialog_badge(
                                "alert01",
                                32.0,
                                18.0,
                                theme.danger,
                                soft(theme.danger),
                            ))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child("This can't be undone."),
                    )
                    .children(self.dialog_error.clone().map(|error| {
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.danger)
                            .child(error)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(secondary_button(theme, "delete-cancel", "Cancel").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.modal = None;
                                    this.dialog_error = None;
                                    cx.notify();
                                }),
                            ))
                            .child(danger_button(theme, "delete-confirm", "Delete").on_click(
                                cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)),
                            )),
                    )
            }
            Modal::Unsaved { path } => {
                let discard_path = path.clone();
                let save_path = path.clone();
                div()
                    .flex()
                    .flex_col()
                    .w(px(440.0))
                    .p_4()
                    .gap_3()
                    .rounded(px(12.0))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation()
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(dialog_badge(
                                "alert01",
                                32.0,
                                18.0,
                                theme.warning,
                                soft(theme.warning),
                            ))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child("Unsaved changes"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child(format!(
                                "\"{}\" has unsaved changes. Save before closing, or discard them?",
                                paths::basename_of(&path)
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                secondary_button(theme, "unsaved-cancel", "Cancel").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.close_modal();
                                        this.refocus_editor = true;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .child(danger_button(theme, "unsaved-discard", "Discard").on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.modal = None;
                                    this.close_tab_now(&discard_path, window, cx);
                                    this.continue_quit(cx);
                                }),
                            ))
                            .child(primary_button(theme, "unsaved-save", "Save").on_click(
                                cx.listener(move |this, _, window, cx| {
                                    if this.save_path(&save_path, cx) {
                                        this.modal = None;
                                        this.close_tab_now(&save_path, window, cx);
                                        this.continue_quit(cx);
                                    }
                                }),
                            )),
                    )
            }
            Modal::Settings { section } => self.render_settings_card(theme, section, cx),
        };

        Some(
            div()
                .id("modal-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                // Occlude so wheel/hover events stop here instead of scrolling the
                // editor and tree behind the dialog.
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_modal();
                        cx.notify();
                    }),
                )
                .child(card.relative().with_animation(
                    "modal-card-in",
                    anim::enter(200),
                    |el, t| el.top(px((1.0 - t) * 12.0)).opacity(t),
                ))
                .with_animation("modal-backdrop-in", anim::enter(180), |el, t| {
                    el.bg(Rgba {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.25 * t,
                    })
                })
                .into_any_element(),
        )
    }

    fn render_settings_card(
        &mut self,
        theme: &Theme,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) -> Div {
        let nav = div()
            .flex()
            .flex_col()
            .gap_1()
            .w(px(130.0))
            .flex_shrink_0()
            .p_2()
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border)
            .child(settings_nav_item(
                theme,
                cx,
                "General",
                "settings01",
                SettingsSection::General,
                section == SettingsSection::General,
            ))
            .child(settings_nav_item(
                theme,
                cx,
                "Appearance",
                "paint-board",
                SettingsSection::Appearance,
                section == SettingsSection::Appearance,
            ))
            .child(settings_nav_item(
                theme,
                cx,
                "Extensions",
                "puzzle",
                SettingsSection::Extensions,
                section == SettingsSection::Extensions,
            ))
            .child(settings_nav_item(
                theme,
                cx,
                "Shortcuts",
                "keyboard",
                SettingsSection::Shortcuts,
                section == SettingsSection::Shortcuts,
            ))
            .child(settings_nav_item(
                theme,
                cx,
                "About",
                "information-circle",
                SettingsSection::About,
                section == SettingsSection::About,
            ));

        let content = match section {
            SettingsSection::General => {
                // Same row as SettingsModal.tsx: the folder in a bordered box, "Not set"
                // when there is none, and "Show in Finder" (or "Show") when there is one.
                // "Change" stays, since it is the native way to pick a folder.
                let folder = self.default_folder.clone().filter(|dir| !dir.is_empty());
                let shown = folder.clone().unwrap_or_else(|| "Not set".to_string());
                let reveal_label = if cfg!(target_os = "macos") {
                    "Show in Finder"
                } else {
                    "Show"
                };
                let default_rows = self.default_app_rows(theme, cx);
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .child(settings_heading(theme, "General"))
                    .children(default_rows)
                    .child(settings_row(
                        theme,
                        "Autosave",
                        Some("Saves open files a moment after you stop typing.".into()),
                        Some(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.fg)
                                        .child("Save automatically"),
                                )
                                .child(
                                    toggle_switch(theme, "autosave-toggle", self.autosave)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.autosave = !this.autosave;
                                            this.persist();
                                            cx.notify();
                                        })),
                                )
                                .into_any_element(),
                        ),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child("Notes folder"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.muted)
                                    .child("Where new files land when nothing is open."),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py_2()
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(theme.border)
                                    .child(
                                        app_icon::icon("folder-open", 16.0)
                                            .flex_shrink_0()
                                            .text_color(theme.muted),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(11.0))
                                            .text_color(theme.fg)
                                            .child(shown),
                                    )
                                    .children(folder.clone().map(|dir| {
                                        secondary_button(theme, "notes-folder-reveal", reveal_label)
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.reveal_path(Path::new(&dir))
                                            }))
                                    }))
                                    .child(
                                        secondary_button(theme, "notes-folder", "Change").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.pick_folder(cx, true)
                                            }),
                                        ),
                                    ),
                            ),
                    )
            }
            SettingsSection::Appearance => {
                // One labelled group per THEMES group, each a grid of equal-width cards.
                // (id, label, swatch) per card; copied out of the THEMES const.
                type Card = (&'static str, &'static str, [u32; 3]);
                let mut groups: Vec<(&'static str, Vec<Card>)> = Vec::new();
                for option in theme::THEMES.iter() {
                    let card: Card = (option.id, option.label, option.swatch);
                    match groups.last_mut() {
                        Some((name, cards)) if *name == option.group => cards.push(card),
                        _ => groups.push((option.group, vec![card])),
                    }
                }
                let mut body = div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_4()
                    .child(settings_heading(theme, "Appearance"))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .pb_3()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(settings_row(
                                theme,
                                "Text size",
                                Some(
                                    "Size of the text in the editor. Also Cmd/Ctrl + and -.".into(),
                                ),
                                Some(self.slider_control(
                                    theme,
                                    Slider::TextSize,
                                    format!("{}%", (self.editor_zoom * 100.0).round()),
                                    cx,
                                )),
                            ))
                            .child(settings_row(
                                theme,
                                "Glass opacity",
                                Some(glass_description(platform::Os::current()).into()),
                                Some(self.slider_control(
                                    theme,
                                    Slider::GlassOpacity,
                                    format!("{}%", (self.glass_opacity * 100.0).round()),
                                    cx,
                                )),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child("Theme"),
                            )
                            .child(div().text_size(px(11.0)).text_color(theme.muted).child(
                                "Choose a colour palette. System follows your OS appearance.",
                            )),
                    );
                for (group, cards) in groups {
                    let mut grid = div().flex().flex_col().gap_2().child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted)
                                    .child(group.to_uppercase()),
                            )
                            .child(div().flex_1().h(px(1.0)).bg(theme.border)),
                    );
                    for chunk in cards.chunks(3) {
                        let mut row = div().flex().flex_row().gap_2();
                        for &(id, label, swatch) in chunk {
                            let selected = self.theme_name == id;
                            row =
                                row.child(theme_card(theme, id, label, swatch, selected).on_click(
                                    cx.listener(move |this, _, _, cx| this.apply_theme(id, cx)),
                                ));
                        }
                        // Keep a short last row at the same column width.
                        for _ in chunk.len()..3 {
                            row = row.child(div().flex_1().min_w(px(0.0)));
                        }
                        grid = grid.child(row);
                    }
                    body = body.child(grid);
                }
                body.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    if let Some(slider) = this.slider_drag {
                        if event.pressed_button == Some(MouseButton::Left) {
                            this.drag_slider(slider, event.position.x, cx);
                        } else {
                            // The button was released outside the page.
                            this.slider_drag = None;
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.slider_drag = None),
                )
            }
            SettingsSection::Shortcuts => {
                let groups =
                    keymap::shortcut_groups(platform::Os::current())
                        .iter()
                        .map(|(group, rows)| {
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.muted)
                                        .child(group.to_uppercase()),
                                )
                                .children(rows.iter().map(|(label, keys)| {
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .h(px(26.0))
                                        .border_b_1()
                                        .border_color(theme.border)
                                        .text_size(px(12.0))
                                        .child(div().text_color(theme.fg).child(*label))
                                        .child(keycaps(theme, keys))
                                }))
                        });
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_4()
                    .child(settings_heading(theme, "Shortcuts"))
                    .children(groups)
            }
            SettingsSection::Extensions => {
                let mut rows = div().flex().flex_col();
                for (id, toggle_id, name, description, applies) in EXTENSIONS {
                    let on = self.extension_enabled(id);
                    let toggle = toggle_switch(theme, toggle_id, on)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_extension(id, cx)));
                    rows = rows.child(extension_row(
                        theme,
                        name,
                        description,
                        applies,
                        toggle,
                        false,
                    ));
                }
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .child(settings_heading(theme, "Extensions"))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child("Built-in extensions. Turn one off to stop it handling its file types. Nothing is downloaded."),
                    )
                    .child(rows)
            }
            SettingsSection::About => div()
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .child(settings_heading(theme, "About"))
                .child(
                    div()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.fg)
                        .child("Zyplus"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child(format!("Version {VERSION}")),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.fg)
                        .child("A local-first markdown editor. Your files stay on your machine."),
                )
                .child(self.update_panel(theme, cx)),
        };

        div()
            .flex()
            .flex_col()
            .w(px(620.0))
            .h(px(470.0))
            .rounded(px(12.0))
            .overflow_hidden()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation()
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(42.0))
                    .px_3()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child("Settings"),
                    )
                    .child(
                        div()
                            .id("settings-close")
                            .w(px(24.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .text_color(theme.muted)
                            .hover(move |style| style.bg(theme.hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.modal = None;
                                cx.notify();
                            }))
                            .child(app_icon::icon("cancel01", 14.0).text_color(theme.muted)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(nav)
                    .child(
                        div()
                            .id("settings-content")
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .overflow_y_scroll()
                            .child(content),
                    ),
            )
    }

    /// The "Default … app" rows for Settings → General. The OS claims come from
    /// `default_app_claims`, read once per visit rather than every frame.
    fn default_app_rows(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let claims = self.default_app_claims();
        let current = platform::Os::current();
        let ids = ["default-app-md", "default-app-csv", "default-app-json"];
        DEFAULT_APPS
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let (label, _, extension) = *row;
                let claimed = claims.claimed[index];
                let button = secondary_button(
                    theme,
                    ids[index],
                    default_app_button_label(current, claimed),
                );
                let button = if claimed {
                    button.opacity(0.4)
                } else {
                    button.on_click(
                        cx.listener(move |this, _, _, cx| this.make_default_app(index, cx)),
                    )
                };
                let mut control = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(button)
                    .when(claimed, |el| {
                        el.child(
                            app_icon::icon("checkmark-circle02", 16.0).text_color(theme.accent),
                        )
                    });
                if let Some(error) = claims.error[index].clone() {
                    control = control.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.danger)
                            .child(error),
                    );
                }
                settings_row(
                    theme,
                    label,
                    Some(default_app_hint(current, extension).into()),
                    Some(control.into_any_element()),
                )
                .into_any_element()
            })
            .collect()
    }

    /// The update block in Settings → About: one status line, a progress bar
    /// while downloading, and the single action for the current state.
    fn update_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let view = self.update_status.panel_view();
        let primary = matches!(
            view.action,
            Some(updater::Action::Download | updater::Action::Restart)
        );
        let button = if primary {
            primary_button(theme, "update-action", view.button.clone())
        } else {
            secondary_button(theme, "update-action", view.button.clone())
        };
        let button = match view.action {
            Some(_) => button.on_click(cx.listener(|this, _, _, cx| this.update_action(cx))),
            None => button.opacity(0.4),
        };

        let color = if view.danger {
            theme.danger
        } else if view.action.is_some() {
            theme.fg
        } else {
            theme.muted
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .mt_3()
            .max_w(px(520.0));
        if !view.text.is_empty() {
            panel = panel.child(
                div()
                    .text_size(px(11.0))
                    .text_color(color)
                    .child(view.text.clone()),
            );
        }
        if let Some(fraction) = view.progress {
            panel = panel.child(
                div()
                    .w(px(320.0))
                    .h(px(6.0))
                    .rounded(px(3.0))
                    .bg(theme.border)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(fraction))
                            .rounded(px(3.0))
                            .bg(theme.accent),
                    ),
            );
        }
        panel.child(button)
    }

    fn render_error(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        // Errors win; a notice (export progress or result) uses the calm style.
        let (text, is_error) = match (&self.error, &self.notice) {
            (Some(error), _) => (error.clone(), true),
            (None, Some(notice)) => (notice.clone(), false),
            (None, None) => return None,
        };
        let color = if is_error { theme.danger } else { theme.muted };
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .flex_shrink_0()
                .bg(if is_error {
                    theme.accent_soft
                } else {
                    theme.surface
                })
                .border_t_1()
                .border_color(if is_error { theme.danger } else { theme.border })
                .text_size(px(11.0))
                .text_color(color)
                .children(is_error.then(|| {
                    app_icon::icon("alert01", 14.0)
                        .flex_shrink_0()
                        .text_color(color)
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(SharedString::from(text.to_string())),
                )
                .child(
                    div()
                        .id("dismiss-error")
                        .px_1()
                        .rounded_full()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            this.notice = None;
                            cx.notify();
                        }))
                        .child(app_icon::icon("cancel01", 12.0).text_color(color)),
                ),
        )
    }
}

/// Where a popup of `w` x `h` opened at (`x`, `y`) lands inside a `vw` x `vh` window:
/// pulled left/up just enough to fit, never off the top-left edge.
fn clamp_menu(x: f32, y: f32, w: f32, h: f32, vw: f32, vh: f32) -> (f32, f32) {
    const MARGIN: f32 = 8.0;
    let left = x.min(vw - w - MARGIN).max(MARGIN.min(x.max(0.0)));
    let top = y.min(vh - h - MARGIN).max(MARGIN.min(y.max(0.0)));
    (left, top)
}

fn settings_nav_item(
    theme: &Theme,
    cx: &mut Context<Zyplus>,
    label: &'static str,
    icon: &'static str,
    target: SettingsSection,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("settings-nav-{label}")))
        .h(px(28.0))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(5.0))
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(if active { theme.accent } else { theme.fg })
        .when(active, |el| el.bg(theme.accent_soft))
        .when(!active, |el| el.hover(move |style| style.bg(theme.hover)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.modal = Some(Modal::Settings { section: target });
            cx.notify();
        }))
        .child(app_icon::icon(icon, 16.0).text_color(if active { theme.accent } else { theme.fg }))
        .child(label)
}

/// One row of Settings → Extensions: name, description and a note, with the toggle on the right.
fn extension_row(
    theme: &Theme,
    name: &'static str,
    description: &'static str,
    note: &'static str,
    toggle: Stateful<Div>,
    disabled: bool,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if disabled { theme.muted } else { theme.fg })
                        .child(name),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child(description),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.muted)
                        .child(note),
                ),
        )
        .child(toggle)
}

/// Shortcut keys drawn as small keycaps: `⌘`, `⇧`, `S` on macOS or `Ctrl`, `Shift`, `S` elsewhere.
fn keycaps(theme: &Theme, keys: &[&'static str]) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_shrink_0()
        .children(keys.iter().map(|key| {
            div()
                .h(px(18.0))
                .min_w(px(18.0))
                .px_1()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(theme.border)
                .text_size(px(10.0))
                .text_color(theme.muted)
                .child(*key)
        }))
}

/// One card of the appearance picker: a miniature app window painted from the
/// theme's swatch, the label and, when selected, a check in the theme's accent
/// plus an accent ring. Cards are equal width (`flex_1`) so rows form a clean grid.
fn theme_card(
    theme: &Theme,
    id: &'static str,
    label: &'static str,
    swatch: [u32; 3],
    selected: bool,
) -> Stateful<Div> {
    let accent = rgb(swatch[2]);
    let ring = gpui::BoxShadow {
        color: accent.into(),
        offset: gpui::point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(1.0),
        inset: false,
    };
    div()
        .id(SharedString::from(format!("theme-{id}")))
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .gap_2()
        .p_1p5()
        .rounded(px(10.0))
        .border_1()
        .border_color(if selected { accent } else { theme.border })
        .cursor_pointer()
        .when(selected, |el| el.shadow(vec![ring]).bg(theme.hover))
        .when(!selected, |el| {
            let hover = theme.hover;
            el.hover(move |style| style.bg(hover))
        })
        .child(theme_preview(theme, id, swatch))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_1()
                .px_1()
                .pb_0p5()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(12.0))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(theme.fg)
                        .child(label),
                )
                .when(selected, |el| {
                    el.child(
                        app_icon::icon("checkmark-circle02", 14.0)
                            .flex_shrink_0()
                            .text_color(accent),
                    )
                }),
        )
}

/// A miniature app window: sidebar strip on the left, a heading bar in the accent
/// colour and three text lines on the right. "System" shows a light half and a
/// dark half.
fn theme_preview(theme: &Theme, id: &str, swatch: [u32; 3]) -> Div {
    let [bg, surface, accent] = swatch.map(rgb);
    let mut window = div()
        .flex()
        .flex_row()
        .w_full()
        .h(px(54.0))
        .overflow_hidden()
        .rounded(px(7.0))
        .border_1()
        .border_color(theme.border);
    let halves: Vec<(Rgba, Rgba, Rgba)> = if id == "system" {
        vec![
            (rgb(0xffffff), rgb(0xe4e4e7), rgb(0x006fee)),
            (rgb(0x18181b), rgb(0x3f3f46), rgb(0x63b3ff)),
        ]
    } else {
        vec![(bg, surface, accent)]
    };
    for (background, strip, bar) in halves {
        let line = |width: f32| {
            div()
                .w(gpui::relative(width))
                .h(px(3.0))
                .rounded(px(2.0))
                .bg(strip)
        };
        window = window.child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .gap_1p5()
                .p_1p5()
                .bg(background)
                .child(
                    div()
                        .w(gpui::relative(0.28))
                        .h_full()
                        .rounded(px(3.0))
                        .bg(strip),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .gap_1()
                        .child(
                            div()
                                .w(gpui::relative(0.55))
                                .h(px(5.0))
                                .rounded(px(2.0))
                                .bg(bar),
                        )
                        .child(line(1.0))
                        .child(line(0.85))
                        .child(line(0.6)),
                ),
        );
    }
    window
}

fn settings_heading(theme: &Theme, label: &'static str) -> Div {
    div()
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg)
        .child(label)
}

fn settings_row(
    theme: &Theme,
    label: &'static str,
    hint: Option<SharedString>,
    control: Option<AnyElement>,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .child(label),
                )
                .children(hint.map(|hint| {
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child(hint)
                })),
        )
        .children(control)
}

/// Where a pointer at window x `x` lands on a slider track starting at `left`
/// and `width` wide, as a value in `min..=max`.
fn slider_value(x: f32, left: f32, width: f32, min: f32, max: f32) -> f32 {
    if width <= 0.0 {
        return min;
    }
    min + ((x - left) / width).clamp(0.0, 1.0) * (max - min)
}

/// A horizontal slider: a track, the filled part up to `frac` (0..=1) and a
/// thumb. The track's painted bounds go into `bounds` so a drag can map the
/// pointer to a value; mouse handling is added by the caller.
fn slider_track(
    theme: &Theme,
    id: &'static str,
    frac: f32,
    bounds: Rc<Cell<Bounds<Pixels>>>,
) -> Stateful<Div> {
    const W: f32 = 160.0;
    const THUMB: f32 = 14.0;
    let x = frac.clamp(0.0, 1.0) * W;
    div()
        .id(id)
        .relative()
        .w(px(W))
        .h(px(20.0))
        .cursor_pointer()
        .child(
            canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .child(
            div()
                .absolute()
                .top(px(8.0))
                .left_0()
                .w_full()
                .h(px(4.0))
                .rounded_full()
                .bg(theme.border),
        )
        .child(
            div()
                .absolute()
                .top(px(8.0))
                .left_0()
                .w(px(x))
                .h(px(4.0))
                .rounded_full()
                .bg(theme.accent),
        )
        .child(
            div()
                .absolute()
                .top(px((20.0 - THUMB) / 2.0))
                .left(px(x - THUMB / 2.0))
                .size(px(THUMB))
                .rounded_full()
                .bg(rgb(0xffffff))
                .border_1()
                .border_color(theme.border),
        )
}

fn toggle_switch(theme: &Theme, id: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(34.0))
        .h(px(20.0))
        .p(px(2.0))
        .flex()
        .flex_row()
        .items_center()
        .rounded(px(10.0))
        .cursor_pointer()
        .bg(if on { theme.accent } else { theme.border })
        .child(
            div()
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(8.0))
                .bg(rgb(0xffffff))
                .when(on, |el| el.ml(px(14.0))),
        )
}

fn mode_button(
    theme: &Theme,
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    selected: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .h(px(22.0))
        .flex()
        .items_center()
        .gap_1()
        .rounded_full()
        .text_size(px(11.0))
        .cursor_pointer()
        .text_color(if selected { theme.accent } else { theme.muted })
        .when(selected, |el| el.bg(theme.accent_soft))
        .when(!selected, |el| el.hover(move |style| style.bg(theme.hover)))
        .child(app_icon::icon(icon, 15.0).text_color(if selected {
            theme.accent
        } else {
            theme.muted
        }))
        .child(label)
}

/// The Hugeicon on a view-mode button: rich text, plain text, table, tree.
fn mode_icon(mode: &str) -> &'static str {
    match mode {
        "rich" => "text-font",
        "table" => "table01",
        "tree" => "list-tree",
        _ => "source-code",
    }
}

/// Corner radius of the sidebar and editor panels, and the gap between them and
/// the window edge.
const PANEL_RADIUS: f32 = window_chrome::PANEL_RADIUS;
const PANEL_GAP: f32 = 8.0;

/// Full width of the sidebar, and how long it takes to slide open or shut.
const SIDEBAR_WIDTH: f32 = 264.0;
const SIDEBAR_ANIM_MS: u64 = 260;
/// The editor panel: `content` on a rounded card floating over the window frame.
///
/// gpui clips `overflow_hidden` to a rectangle, so on opaque themes a
/// frame-coloured border ring on an oversized absolute element, clipped to the
/// card, repaints the exact area outside the arc. On Glass, `frame` is
/// translucent, so painting a ring over opaque child corners (or over the
/// translucent frame itself) would bleed or double-composite; instead we omit
/// the ring and keep every child that touches a panel corner rounded or
/// transparent so `card`'s own rounded background forms the clean arc.
fn rounded_panel(
    card: Rgba,
    frame: Rgba,
    glass: bool,
    left_gap: f32,
    content: impl IntoElement,
) -> Div {
    const RING: f32 = 24.0;
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .ml(px(left_gap))
        .mr(px(PANEL_GAP))
        .mb(px(PANEL_GAP))
        .overflow_hidden()
        .rounded(px(PANEL_RADIUS))
        .bg(card)
        .child(content)
        .when(!glass, |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(-RING))
                    .left(px(-RING))
                    .right(px(-RING))
                    .bottom(px(-RING))
                    .border(px(RING))
                    .border_color(frame)
                    .rounded(px(PANEL_RADIUS + RING)),
            )
        })
}

/// A square icon-only control (tab bar, sidebar header, find bar). The glyph
/// carries its own colour, so callers pick it per state.
fn icon_button(theme: &Theme, id: &'static str, glyph: gpui::Svg, size: f32) -> Stateful<Div> {
    let hover = theme.hover;
    div()
        .id(id)
        .w(px(size))
        .h(px(size))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded_full()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(glyph)
}

/// A folder row's hover button ("New file here", "New folder here"). It stops
/// its mouse-down and click here, so the row is not selected or toggled.
fn tree_action(
    theme: &Theme,
    id_prefix: &'static str,
    dir: String,
    icon: &'static str,
    action: MenuAction,
    cx: &Context<Zyplus>,
) -> Stateful<Div> {
    let hover = theme.sidebar_hover;
    div()
        .id(SharedString::from(format!("{id_prefix}-{dir}")))
        .w(px(24.0))
        .h(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
            cx.stop_propagation()
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.run_menu(action.clone(), window, cx);
        }))
        .child(app_icon::icon(icon, 14.0).text_color(theme.muted))
}

/// A Hugeicon followed by a label, for buttons. `color` is the button's text
/// colour: an SVG only paints with its own colour, so it can't inherit it.
fn icon_label(icon: &'static str, size: f32, color: Rgba, label: &'static str) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(app_icon::icon(icon, size).text_color(color))
        .child(label)
}

/// The round badge at the start of a dialog title.
fn dialog_badge(icon: &'static str, size: f32, glyph: f32, color: Rgba, background: Rgba) -> Div {
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size / 2.0))
        .bg(background)
        .text_color(color)
        .child(app_icon::icon(icon, glyph).text_color(color))
}

/// A translucent version of a colour, for badge backgrounds.
fn soft(color: Rgba) -> Rgba {
    Rgba { a: 0.14, ..color }
}

/// The element id of a view-mode button in the tab bar.
fn mode_button_id(mode: &str) -> &'static str {
    match mode {
        "rich" => "mode-rich",
        "plain" => "mode-plain",
        "table" => "mode-table",
        "text" => "mode-text",
        "tree" => "mode-tree",
        _ => "mode-other",
    }
}

fn toolbar_button(theme: &Theme, id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(26.0))
        .px_2()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded_full()
        .cursor_pointer()
        .text_size(px(11.0))
        .text_color(theme.fg)
        .hover(move |style| style.bg(theme.hover))
        .child(label)
}

fn primary_button(theme: &Theme, id: &'static str, label: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.0))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .bg(theme.accent)
        .text_color(theme.on_accent())
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .hover(move |style| style.opacity(0.9))
        .child(label)
}

fn secondary_button(theme: &Theme, id: &'static str, label: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.0))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .text_color(theme.fg)
        .text_size(px(12.0))
        .hover(move |style| style.bg(theme.hover))
        .child(label)
}

fn danger_button(theme: &Theme, id: &'static str, label: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.0))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .bg(theme.danger)
        .text_color(theme.on_danger())
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .hover(move |style| style.opacity(0.9))
        .child(label)
}

impl Focusable for Zyplus {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Zyplus {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_shell(window, cx)
    }
}

impl Zyplus {
    fn render_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if std::mem::take(&mut self.refocus_editor) {
            self.focus_editor(window, cx);
        }
        if std::mem::take(&mut self.focus_modal) {
            self.focus_open_modal(window, cx);
        }
        if std::mem::take(&mut self.focus_fullscreen) {
            if let Some(viewer) = &self.fullscreen {
                window.focus(&viewer.focus, cx);
            }
        }
        let native_glass = native_glass::supported();
        let fullscreen = window.is_fullscreen();
        let raw_theme = self.theme(window, native_glass);
        let chrome = window_chrome::chrome_for_window(window);
        let backdrop = window_chrome::window_background_for(
            chrome.os,
            self.wayland_display.as_deref(),
            &raw_theme,
            native_glass,
            fullscreen,
        );
        if self.window_background != Some(backdrop) {
            window.set_background_appearance(backdrop);
            self.window_background = Some(backdrop);
        }
        let show_native_glass = backdrop == gpui::WindowBackgroundAppearance::Transparent;
        self.native_glass
            .sync(window, show_native_glass, raw_theme.is_dark());
        let theme = if backdrop != gpui::WindowBackgroundAppearance::Opaque {
            raw_theme
        } else {
            raw_theme.into_opaque_chrome()
        };
        window_chrome::apply_client_inset(window, &chrome);
        let welcome_up = self.welcome;

        // Drawn over the empty shell instead of replacing it, so the global
        // shortcuts stay bound while the welcome screen is up.
        let welcome = if self.welcome {
            Some(
                self.render_welcome(&theme, cx)
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .with_animation("welcome-in", anim::enter(320), |el, t| el.opacity(t))
                    .into_any_element(),
            )
        } else {
            None
        };

        if self.find.as_ref().map(|find| find.dirty).unwrap_or(false) {
            self.refresh_find(cx);
        }

        if !self.focus_placed {
            self.focus_placed = true;
            self.focus_editor(window, cx);
        }

        let title = match self.active_tab() {
            Some(tab) => format!(
                "{}{} — Zyplus",
                if tab.dirty { "• " } else { "" },
                tab.title
            ),
            None => "Zyplus".to_string(),
        };
        if window.window_title() != title {
            window.set_window_title(&title);
        }

        // How open the sidebar is right now: it glides, so the width, the panel
        // gap and the tab bar padding are all derived from this one value.
        let now = Instant::now();
        let sidebar_open = self.sidebar_anim.value(now);
        if !self.sidebar_anim.settled(now) || !self.toggle_hover.settled(now) {
            window.request_animation_frame();
        }
        let sidebar_width = SIDEBAR_WIDTH * sidebar_open;
        let sidebar = if sidebar_open <= 0.0 && self.sidebar_collapsed {
            None
        } else {
            // The sidebar keeps its full width inside a clipping box that
            // narrows, so it is revealed (and slides a little) instead of
            // reflowing while it moves.
            let inner = self
                .render_sidebar(&theme, &chrome, window, cx)
                .ml(px(-(1.0 - sidebar_open) * 40.0))
                .when(sidebar_open < 1.0, |el| el.opacity(sidebar_open));
            Some(
                div()
                    .flex()
                    .flex_row()
                    .w(px(sidebar_width))
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(inner)
                    .into_any_element(),
            )
        };
        let toggle = if welcome_up {
            None
        } else {
            Some(self.render_sidebar_toggle(&theme, &chrome, cx))
        };
        let tab_bar = self.render_tab_bar(&theme, &chrome, sidebar_width, cx);
        // A new tab or view mode fades its content in.
        let body_key = SharedString::from(format!(
            "body-{}-{}",
            self.active.as_deref().unwrap_or(""),
            self.active_tab().map(|tab| tab.mode.as_str()).unwrap_or("")
        ));
        let body =
            self.render_body(&theme, cx)
                .with_animation(body_key, anim::enter(160), |el, t| {
                    el.opacity(0.4 + 0.6 * t)
                });
        let error_banner = self.render_error(&theme, cx).map(|banner| {
            banner.with_animation("error-in", anim::enter(180), |el, t| el.opacity(t))
        });
        let menu = self.render_menu(&theme, window.viewport_size(), cx);
        let modal = self.render_modal(&theme, cx);
        let fullscreen = self.render_fullscreen(&theme, window.viewport_size(), &chrome, cx);
        let welcome_chrome = if welcome_up && chrome.shows_window_controls() {
            let close_entity = cx.entity().downgrade();
            Some(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(window_chrome::TOP_BAR_HEIGHT))
                    .flex()
                    .flex_row()
                    .child(window_chrome::drag_area(div().flex_1().h_full(), &chrome))
                    .children(window_chrome::window_controls(
                        &chrome,
                        &theme,
                        "welcome",
                        move |window, cx| {
                            let should_close = close_entity
                                .update(cx, |this, cx| this.confirm_quit(window, cx))
                                .unwrap_or(true);
                            if should_close {
                                window.remove_window();
                            }
                        },
                    )),
            )
        } else {
            None
        };

        let root = div()
            .key_context("Zyplus")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.frame_bg)
            .text_color(theme.fg)
            .text_size(px(13.0));
        let root = if chrome.draw_resize_edges && theme.glass {
            window_chrome::round_csd_corners(
                root,
                chrome.tiling,
                px(window_chrome::CSD_CORNER_RADIUS),
            )
        } else {
            root
        };
        // While the Welcome screen is up, the app actions are not bound: they
        // would act on the hidden shell (Cmd-, opened Settings underneath it).
        let root = if welcome_up {
            root
        } else {
            root.on_action(cx.listener(Self::save_action))
                .on_action(cx.listener(Self::export_md_action))
                .on_action(cx.listener(Self::export_pdf_action))
                .on_action(cx.listener(Self::new_file_action))
                .on_action(cx.listener(Self::new_folder_action))
                .on_action(cx.listener(Self::close_tab_action))
                .on_action(cx.listener(Self::delete_selection_action))
                .on_action(cx.listener(Self::close_overlay_action))
                .on_action(cx.listener(Self::toggle_sidebar_action))
                .on_action(cx.listener(Self::toggle_mode_action))
                .on_action(cx.listener(Self::zoom_in_action))
                .on_action(cx.listener(Self::zoom_out_action))
                .on_action(cx.listener(Self::zoom_reset_action))
                .on_action(cx.listener(Self::open_file_action))
                .on_action(cx.listener(Self::open_folder_action))
                .on_action(cx.listener(Self::find_action))
                .on_action(cx.listener(Self::replace_action))
                .on_action(cx.listener(Self::find_next_action))
                .on_action(cx.listener(Self::find_prev_action))
                .on_action(cx.listener(Self::settings_action))
                .on_action(cx.listener(Self::about_action))
                .on_action(cx.listener(Self::shortcuts_action))
                .on_action(cx.listener(Self::copy_markdown_action))
                .on_action(cx.listener(Self::copy_path_action))
                .on_action(cx.listener(Self::next_tab))
                .on_action(cx.listener(Self::prev_tab))
                .on_action(cx.listener(Self::go_to_tab_1))
                .on_action(cx.listener(Self::go_to_tab_2))
                .on_action(cx.listener(Self::go_to_tab_3))
                .on_action(cx.listener(Self::go_to_tab_4))
                .on_action(cx.listener(Self::go_to_tab_5))
                .on_action(cx.listener(Self::go_to_tab_6))
                .on_action(cx.listener(Self::go_to_tab_7))
                .on_action(cx.listener(Self::go_to_tab_8))
                .on_action(cx.listener(Self::go_to_tab_9))
        };
        let shell = root
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.0))
                    .children(sidebar)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .child(tab_bar)
                            .child(rounded_panel(
                                theme.bg,
                                theme.frame_bg,
                                theme.glass,
                                anim::lerp(PANEL_GAP, PANEL_GAP / 2.0, sidebar_open),
                                body,
                            )),
                    ),
            )
            .children(toggle)
            .children(error_banner)
            .children(menu)
            .children(modal)
            .children(fullscreen.map(|view| {
                view.with_animation("fullscreen-in", anim::enter(200), |el, t| el.opacity(t))
            }))
            .children(welcome)
            .children(welcome_chrome)
            .into_any_element();
        window_chrome::decorate_window(shell, &chrome, &theme)
    }
}

// The nine tab actions share a body; the macro keeps them from drifting apart.
macro_rules! go_to_tab_actions {
    ($($method:ident, $action:ident => $number:expr);* $(;)?) => {
        impl Zyplus {
            $(
                fn $method(&mut self, _: &$action, window: &mut Window, cx: &mut Context<Self>) {
                    self.goto_tab($number, window, cx);
                }
            )*
        }
    };
}

go_to_tab_actions!(
    go_to_tab_1, GoToTab1 => 1;
    go_to_tab_2, GoToTab2 => 2;
    go_to_tab_3, GoToTab3 => 3;
    go_to_tab_4, GoToTab4 => 4;
    go_to_tab_5, GoToTab5 => 5;
    go_to_tab_6, GoToTab6 => 6;
    go_to_tab_7, GoToTab7 => 7;
    go_to_tab_8, GoToTab8 => 8;
    go_to_tab_9, GoToTab9 => 9;
);

// ---- OS integration: external open requests, quit, menus -----------------
//
// Files reach the app three ways: the command line (`os::cli_file_args`), a
// second launch forwarded over the single-instance socket, and macOS "Open
// With" / double-click (`App::on_open_urls`). The first is opened when the
// window is built. The other two are queued and drained by a poll loop in
// `main`, which hands each batch to `open_external` on the main thread.

actions!(zyplus_os, [Quit, HideApp, HideOthers, Minimize, Zoom]);

/// Local paths from one open request, sorted by what they are on disk.
#[derive(Debug, Default, PartialEq)]
struct OpenPlan {
    folders: Vec<String>,
    files: Vec<String>,
    missing: Vec<String>,
}

fn plan_open(paths: Vec<String>) -> OpenPlan {
    let mut plan = OpenPlan::default();
    for path in paths {
        let on_disk = Path::new(&path);
        if on_disk.is_dir() {
            plan.folders.push(path);
        } else if on_disk.is_file() {
            plan.files.push(path);
        } else {
            plan.missing.push(path);
        }
    }
    plan
}

/// The main window, when one is open.
fn zyplus_window(cx: &App) -> Option<gpui::WindowHandle<Zyplus>> {
    cx.windows()
        .into_iter()
        .find_map(|handle| handle.downcast::<Zyplus>())
}

fn main_window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(
        None,
        size(
            px(window_chrome::DEFAULT_WINDOW_WIDTH),
            px(window_chrome::DEFAULT_WINDOW_HEIGHT),
        ),
        cx,
    );
    window_chrome::main_window_options(platform::Os::current(), bounds)
}

/// Opens the main window. `paths` open as tabs, which also skips the welcome
/// screen. Closing the window with unsaved edits asks first. Opening is
/// asynchronous in gpui 0.3, so `then` gets the handle (or `None` on failure)
/// once the window exists.
fn open_main_window(
    paths: Vec<String>,
    cx: &mut App,
    then: impl FnOnce(Option<gpui::WindowHandle<Zyplus>>, &mut App) + 'static,
) {
    let opening = cx.open_window(main_window_options(cx), |window, cx| {
        let view = cx.new(Zyplus::new);
        // Re-render when the OS theme or Wayland decoration mode changes.
        window
            .observe_window_appearance(|window, _| window.refresh())
            .detach();
        if !paths.is_empty() {
            view.update(cx, |this, cx| this.open_paths(paths, window, cx));
        }
        let guard = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            guard
                .update(cx, |this, cx| this.confirm_quit(window, cx))
                .unwrap_or(true)
        });
        view
    });
    cx.spawn(async move |cx| {
        let handle = opening.await;
        if let Err(err) = &handle {
            eprintln!("zyplus: could not open the main window: {err}");
        }
        cx.update(|cx| then(handle.ok(), cx));
    })
    .detach();
}

/// Opens paths in the main window, or a new one if it was closed. An empty
/// list only brings the window forward.
fn open_external(paths: Vec<String>, cx: &mut App) {
    match zyplus_window(cx) {
        Some(handle) => {
            let _ = handle.update(cx, |this, window, cx| {
                this.open_paths(paths, window, cx);
                window.activate_window();
            });
        }
        None => {
            open_main_window(paths, cx, |_, cx| cx.activate(true));
            return;
        }
    }
    cx.activate(true);
}

/// Runs an action on the active window, if there is one.
fn with_active_window(cx: &mut App, f: impl FnOnce(&mut Window)) {
    if let Some(handle) = cx.active_window() {
        let _ = handle.update(cx, |_, window, _| f(window));
    }
}

/// Cmd-Q and the Quit menu item. Quits once no window has unsaved edits left
/// to decide about; otherwise the first dirty tab gets the Save-changes prompt
/// and the quit waits for that decision (`continue_quit` picks it up again).
///
/// Cmd-Q arrives while the window is busy dispatching its key, so the window
/// cannot be updated here. That is not a "may quit": the check is retried
/// once the window is free.
fn request_quit(cx: &mut App) {
    let handles: Vec<gpui::WindowHandle<Zyplus>> = cx
        .windows()
        .into_iter()
        .filter_map(|handle| handle.downcast::<Zyplus>())
        .collect();
    for handle in handles {
        let decided = handle.update(cx, |this, window, cx| {
            let may_quit = this.confirm_quit(window, cx);
            if !may_quit {
                this.quitting = true;
            }
            may_quit
        });
        match decided {
            Ok(true) => {}
            Ok(false) => return,
            Err(_) => {
                cx.defer(request_quit);
                return;
            }
        }
    }
    updater::relaunch_on_exit();
    cx.quit();
}

/// The menu bar. Items dispatch their action to the focused window, so the
/// Zyplus handlers and the editor's own actions both see them.
fn app_menus() -> Vec<gpui::Menu> {
    vec![
        gpui::Menu {
            name: "Zyplus".into(),
            items: vec![
                // The About section lives in Settings; the item opens it there.
                gpui::MenuItem::action("About Zyplus", ShowAbout),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Settings…", Settings),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Hide Zyplus", HideApp),
                gpui::MenuItem::action("Hide Others", HideOthers),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Quit Zyplus", Quit),
            ],
            disabled: false,
        },
        gpui::Menu {
            name: "File".into(),
            items: vec![
                gpui::MenuItem::action("New File", NewFile),
                gpui::MenuItem::action("New Folder", NewFolder),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Open File…", OpenFile),
                gpui::MenuItem::action("Open Folder…", OpenFolder),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Save", Save),
                gpui::MenuItem::action("Export as .md", ExportMd),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Close Tab", CloseTab),
            ],
            disabled: false,
        },
        gpui::Menu {
            name: "Edit".into(),
            items: vec![
                gpui::MenuItem::action("Undo", editor::Undo),
                gpui::MenuItem::action("Redo", editor::Redo),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Cut", editor::Cut),
                gpui::MenuItem::action("Copy", editor::Copy),
                gpui::MenuItem::action("Paste", editor::Paste),
                gpui::MenuItem::action("Paste as Plain Text", editor::PastePlain),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Select All", editor::SelectAll),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Find", Find),
                gpui::MenuItem::action("Replace", Replace),
            ],
            disabled: false,
        },
        gpui::Menu {
            name: "View".into(),
            items: vec![
                gpui::MenuItem::action("Toggle Sidebar", ToggleSidebar),
                gpui::MenuItem::action("Toggle Rich / Plain", ToggleMode),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Zoom In", ZoomIn),
                gpui::MenuItem::action("Zoom Out", ZoomOut),
                gpui::MenuItem::action("Actual Size", ZoomReset),
                gpui::MenuItem::action("Fold Section", rich_editor::Fold),
                gpui::MenuItem::action("Unfold Section", rich_editor::Unfold),
                gpui::MenuItem::action("Fold All", rich_editor::FoldAll),
                gpui::MenuItem::action("Unfold All", rich_editor::UnfoldAll),
            ],
            disabled: false,
        },
        gpui::Menu {
            name: "Window".into(),
            items: vec![
                gpui::MenuItem::action("Minimize", Minimize),
                gpui::MenuItem::action("Zoom", Zoom),
            ],
            disabled: false,
        },
    ]
}

impl Zyplus {
    /// Opens files and folders the OS or the command line asked for. A file
    /// outside every open folder still opens as a tab, as Open File does.
    fn open_paths(&mut self, paths: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        self.welcome = false;
        let plan = plan_open(paths);
        for dir in plan.folders {
            self.add_folder(dir, cx);
        }
        for file in plan.files {
            self.open_document(&file, Some(window), cx);
        }
        if let Some(first) = plan.missing.first() {
            let message = if plan.missing.len() == 1 {
                format!("Could not find {}.", paths::basename_of(first))
            } else {
                format!("Could not find {} items.", plan.missing.len())
            };
            self.error = Some(message.into());
            cx.notify();
        }
    }

    /// Whether the window may close now. Edits that autosave (or are untitled)
    /// are written first. Any other dirty tab gets the Save-changes prompt and
    /// this returns false; the user decides, then closes again.
    fn confirm_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.autosave_dirty(cx);
        let Some(path) = first_unsaved(self.tabs.iter().map(|tab| (tab.path.as_str(), tab.dirty)))
            .map(str::to_string)
        else {
            return true;
        };
        window.activate_window();
        self.dialog_error = None;
        self.focus_modal = true;
        self.modal = Some(Modal::Unsaved { path });
        cx.notify();
        false
    }

    /// After a Save-changes decision made during Cmd-Q: asks about the next
    /// unsaved tab, or quits once none is left.
    fn continue_quit(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            cx.defer(request_quit);
        }
    }
}

fn main() {
    // A second launch hands its files to the running instance and exits here,
    // before GPUI starts.
    let primary = match os::acquire_single_instance() {
        os::SingleInstance::Primary(primary) => primary,
        os::SingleInstance::Forwarded => std::process::exit(0),
    };
    let startup_files = os::cli_file_args();

    // Double-click and "Open With" on macOS. These callbacks run before
    // `run` starts and have no App, so URLs are queued for the poll loop.
    let (url_tx, url_rx) = std::sync::mpsc::channel::<Vec<String>>();
    let app = gpui_platform::application().with_assets(app_icon::Assets);
    app.on_open_urls(move |urls| {
        let _ = url_tx.send(os::urls_to_paths(&urls));
        os::wake();
    });
    // Clicking the Dock icon with no window open brings one back.
    app.on_reopen(|cx| {
        if zyplus_window(cx).is_none() {
            open_main_window(Vec::new(), cx, |_, cx| cx.activate(true));
            return;
        }
        cx.activate(true);
    });

    app.run(move |cx: &mut App| {
        app_icon::set_dock_icon();
        editor::init_mono_font(&cx.text_system().all_font_names());
        let os = platform::Os::current();
        cx.bind_keys(keymap::app_bindings(os));
        cx.bind_keys(keymap::editor_bindings(os));
        cx.bind_keys(keymap::json_bindings());
        RichEditor::bind_keys(cx);
        editor::bind_nav_keys(cx);

        cx.set_menus(app_menus());
        cx.on_action(|_: &Quit, cx| request_quit(cx));
        if window_chrome::supports_app_hide(os) {
            cx.on_action(|_: &HideApp, cx| cx.hide());
            cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        }
        if os == platform::Os::Mac {
            cx.on_action(|_: &Minimize, cx| {
                with_active_window(cx, |window| window.minimize_window())
            });
            cx.on_action(|_: &Zoom, cx| with_active_window(cx, |window| window.zoom_window()));
        }

        // Other platforms quit with their last window. macOS keeps the app
        // running, as its apps do.
        cx.on_window_closed(|cx, _| {
            if window_chrome::should_quit_when_all_windows_closed(platform::Os::current())
                && cx.windows().is_empty()
            {
                updater::relaunch_on_exit();
                cx.quit();
            }
        })
        .detach();

        open_main_window(startup_files, cx, |main_window, cx| {
            let Some(main_window) = main_window else {
                cx.quit();
                return;
            };
            #[cfg(debug_assertions)]
            test_script::spawn(main_window, cx);
            #[cfg(not(debug_assertions))]
            let _ = main_window;
        });

        // Drains files from later launches and from the OS. `primary` is moved
        // in so the single-instance socket lives as long as this task does. The
        // task sleeps until `os::wake` is called (a forwarded launch or an
        // open-URL event), so an idle app does not wake up to poll.
        let (wake_tx, mut wake_rx) = futures::channel::mpsc::unbounded::<()>();
        os::set_wake(wake_tx);
        cx.spawn(async move |cx| loop {
            let mut batches: Vec<Vec<String>> = Vec::new();
            while let Ok(batch) = primary.requests.try_recv() {
                batches.push(batch);
            }
            while let Ok(batch) = url_rx.try_recv() {
                batches.push(batch);
            }
            for batch in batches {
                cx.update(|cx| open_external(batch, cx));
            }
            if futures::StreamExt::next(&mut wake_rx).await.is_none() {
                return;
            }
        })
        .detach();

        cx.activate(true);
    });
}

#[cfg(test)]
mod open_request_tests {
    use super::{plan_open, OpenPlan};
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zy-open-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sorts_request_paths_into_folders_files_and_missing() {
        let dir = scratch("plan");
        let file = dir.join("a.md");
        std::fs::write(&file, "# a").unwrap();
        let sub = dir.join("notes");
        std::fs::create_dir_all(&sub).unwrap();
        let gone = dir.join("gone.md");

        let f = file.to_string_lossy().into_owned();
        let d = sub.to_string_lossy().into_owned();
        let m = gone.to_string_lossy().into_owned();
        let plan = plan_open(vec![f.clone(), d.clone(), m.clone()]);
        assert_eq!(
            plan,
            OpenPlan {
                folders: vec![d],
                files: vec![f],
                missing: vec![m],
            }
        );
        assert_eq!(plan_open(Vec::new()), OpenPlan::default());

        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod menu_clamp_tests {
    use super::clamp_menu;

    #[test]
    fn menus_stay_inside_the_window() {
        // Plenty of room: unchanged.
        assert_eq!(
            clamp_menu(100.0, 100.0, 220.0, 200.0, 800.0, 600.0),
            (100.0, 100.0)
        );
        // Near the bottom: slides up so the last row is visible.
        assert_eq!(
            clamp_menu(60.0, 590.0, 220.0, 280.0, 800.0, 600.0),
            (60.0, 312.0)
        );
        // Near the right edge: slides left.
        assert_eq!(
            clamp_menu(790.0, 20.0, 220.0, 100.0, 800.0, 600.0),
            (572.0, 20.0)
        );
        // Taller than the window: pinned near the top.
        let (_, top) = clamp_menu(10.0, 300.0, 220.0, 900.0, 800.0, 600.0);
        assert!(top <= 8.0 || top < 300.0);
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    fn names_of(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn cmd_9_is_the_last_tab_and_other_out_of_range_keys_do_nothing() {
        assert_eq!(goto_index(3, 1), Some(0));
        assert_eq!(goto_index(3, 3), Some(2));
        assert_eq!(goto_index(3, 9), Some(2), "Cmd-9 goes to the last tab");
        assert_eq!(goto_index(12, 9), Some(11));
        // Out of range is a no-op, not a clamp to the last tab.
        assert_eq!(goto_index(3, 4), None);
        assert_eq!(goto_index(3, 8), None);
        assert_eq!(goto_index(0, 1), None);
        assert_eq!(goto_index(0, 9), None);
    }

    #[test]
    fn closing_the_active_tab_activates_the_last_remaining_one() {
        let remaining = names_of(&["/a.md", "/c.md"]);
        // The active tab was /b.md: the last remaining tab wins, not the left neighbour.
        assert_eq!(
            active_after_close(Some("/b.md"), "/b.md", &remaining),
            Some("/c.md".to_string())
        );
        // Closing a background tab keeps the active one.
        assert_eq!(
            active_after_close(Some("/a.md"), "/b.md", &remaining),
            Some("/a.md".to_string())
        );
        // Closing the last tab leaves nothing active.
        assert_eq!(active_after_close(Some("/a.md"), "/a.md", &[]), None);
    }

    #[test]
    fn quit_asks_about_the_first_unsaved_tab_only() {
        let tabs = [("/a.md", false), ("/b.md", true), ("/c.md", true)];
        assert_eq!(first_unsaved(tabs.iter().copied()), Some("/b.md"));
        assert_eq!(first_unsaved([("/a.md", false)].into_iter()), None);
        assert_eq!(first_unsaved(std::iter::empty()), None);
    }

    #[test]
    fn an_unreadable_or_emptied_session_is_not_overwritten() {
        // Restore came back empty from a stored session: keep it.
        assert!(!may_overwrite_session(true, 0, 0));
        // The user opened something: the session is written again.
        assert!(may_overwrite_session(true, 0, 1));
        assert!(may_overwrite_session(true, 1, 0));
        assert!(may_overwrite_session(false, 0, 0));
    }

    #[test]
    fn name_hints_reuse_the_web_rules_and_stay_quiet_when_empty() {
        assert_eq!(
            live_name_error(""),
            None,
            "empty is not finished, not an error"
        );
        assert_eq!(live_name_error("   "), None);
        assert_eq!(live_name_error("a/b"), paths::invalid_name_reason("a/b"));
        assert!(live_name_error("CON").is_some());
        assert_eq!(live_name_error("  notes  "), None);
    }

    #[test]
    fn files_open_in_rich_by_default_but_csv_and_json_keep_their_own() {
        let no_extensions = |_: &str| false;
        for path in ["/n/a.md", "/n/a.markdown", "/n/a.txt", "/n/Welcome.md"] {
            let kind = view_kind::kind_for_path(path, no_extensions);
            assert_eq!(view_kind::default_mode(kind), Some("rich"), "{path}");
        }
        let all_extensions = |_: &str| true;
        let csv = view_kind::kind_for_path("/n/a.csv", all_extensions);
        assert_eq!(view_kind::default_mode(csv), None);
        let json = view_kind::kind_for_path("/n/a.json", all_extensions);
        assert_eq!(view_kind::default_mode(json), None);
        // A saved mode still wins on restore.
        let md = view_kind::kind_for_path("/n/a.md", no_extensions);
        assert_eq!(view_kind::normalize_mode(md, "plain"), Some("plain"));
    }

    #[test]
    fn welcome_note_matches_the_web_text() {
        let mac = welcome_note(platform::Os::Mac);
        assert!(mac.starts_with("# Welcome to Zyplus\n"));
        assert!(mac.contains("Press `⌘E` (`Ctrl+E` on Windows and Linux)"));
        assert!(mac.contains("Diagrams and math render once you turn on **Mermaid** and **KaTeX** in Settings → Extensions:"));
        assert!(mac.contains("```mermaid\nflowchart LR\n"));
        assert!(mac.contains("```latex\ne^{i\\pi} + 1 = 0\n"));
        assert!(mac.ends_with("Happy writing!\n"));
        // Header and separator rows are not shortcuts; the table has seven.
        let rows = mac
            .lines()
            .filter(|line| line.starts_with("| ") && !line.starts_with("| Action"))
            .count();
        assert_eq!(rows, 7);

        for os in [platform::Os::Windows, platform::Os::Linux] {
            let note = welcome_note(os);
            assert!(note.starts_with("# Welcome to Zyplus\n"));
            assert!(note.contains("Press `Ctrl+E` to flip this tab"));
            assert!(note.contains("Settings (`Ctrl+,`)"));
            assert!(note.contains("`Ctrl+O`, or open a single file with `Ctrl+Shift+O`"));
            assert!(note.contains("| All shortcuts | `Ctrl+/` |"));
            assert!(
                !note.contains('⌘') && !note.contains('⇧') && !note.contains('⌥'),
                "{os:?}: welcome note must not contain macOS modifier glyphs"
            );
            let rows = note
                .lines()
                .filter(|line| line.starts_with("| ") && !line.starts_with("| Action"))
                .count();
            assert_eq!(rows, 7);
        }
    }
}

#[cfg(test)]
mod menu_parity_tests {
    use super::{
        actions_menu_items, remapped_path, reveal_label, row_menu_items, tab_menu_items,
        tree_area_items, MenuItem,
    };

    fn labels(items: &[MenuItem]) -> Vec<&'static str> {
        items.iter().map(|item| item.label).collect()
    }

    fn disabled(items: &[MenuItem], label: &str) -> bool {
        items
            .iter()
            .find(|item| item.label == label)
            .map(|item| item.disabled)
            .unwrap_or(false)
    }

    #[test]
    fn tab_right_click_menu_matches_the_web_tab_menu() {
        let clean = tab_menu_items("/n/a.md", false, true);
        assert_eq!(
            labels(&clean),
            [
                "Save",
                "Close",
                "Close Others",
                "Close All",
                reveal_label(),
                "Copy Path"
            ]
        );
        assert!(disabled(&clean, "Save"), "Save is disabled on a clean tab");

        let dirty = tab_menu_items("/n/a.md", true, true);
        assert!(!disabled(&dirty, "Save"));

        // An untitled tab that is not on disk offers no Reveal.
        let unsaved = tab_menu_items("/n/Untitled.md", true, false);
        assert_eq!(
            labels(&unsaved),
            ["Save", "Close", "Close Others", "Close All", "Copy Path"]
        );
    }

    #[test]
    fn tab_bar_actions_menu_is_a_different_list() {
        let clean = actions_menu_items("/n/a.md", false, true);
        assert_eq!(
            labels(&clean),
            [
                "Save",
                "Find in document",
                "Copy Markdown",
                "Copy Path",
                "Export as .md",
                "Export as PDF…",
                reveal_label()
            ]
        );
        assert!(disabled(&clean, "Save"));
        assert!(!disabled(
            &actions_menu_items("/n/a.md", true, true),
            "Save"
        ));
        assert!(
            !labels(&clean).contains(&"Close"),
            "close items belong to the right-click menu"
        );
        assert_eq!(
            labels(&actions_menu_items("/n/Untitled.md", false, false)),
            [
                "Save",
                "Find in document",
                "Copy Markdown",
                "Copy Path",
                "Export as .md",
                "Export as PDF…"
            ]
        );
    }

    #[test]
    fn folder_rows_offer_reveal_and_copy_path() {
        assert_eq!(
            labels(&row_menu_items("/p/notes", true, false)),
            [
                "New File",
                "New Folder",
                "Rename",
                reveal_label(),
                "Copy Path",
                "Delete"
            ]
        );
        assert_eq!(
            labels(&row_menu_items("/p", true, true)),
            [
                "New File",
                "New Folder",
                reveal_label(),
                "Copy Path",
                "Close Project"
            ]
        );
    }

    #[test]
    fn file_rows_keep_their_actions() {
        // File row actions include Copy Markdown and Export Markdown before Delete.
        assert_eq!(
            labels(&row_menu_items("/p/a.md", false, false)),
            [
                "Open",
                "Rename",
                "Duplicate",
                reveal_label(),
                "Copy Path",
                "Copy Markdown",
                "Export Markdown…",
                "Delete"
            ]
        );
    }

    #[test]
    fn empty_tree_area_offers_creation_and_opening() {
        assert_eq!(
            labels(&tree_area_items(Some("/p"))),
            [
                "New File",
                "New Folder",
                "Open File...",
                "Add Project Folder..."
            ]
        );
        assert_eq!(
            labels(&tree_area_items(None)),
            ["Open File...", "Add Project Folder..."]
        );
    }

    #[test]
    fn remapped_path_moves_only_paths_inside_the_renamed_one() {
        // A file renamed: itself moves, a sibling sharing the prefix stays.
        assert_eq!(remapped_path("/n/a.md", "/n/a.md", "/n/b.md"), "/n/b.md");
        assert_eq!(
            remapped_path("/n/a.md.bak", "/n/a.md", "/n/b.md"),
            "/n/a.md.bak"
        );
        // A folder renamed: everything under it moves, a same-prefix sibling does not.
        assert_eq!(
            remapped_path("/n/dir/x/y.md", "/n/dir", "/n/new"),
            "/n/new/x/y.md"
        );
        assert_eq!(
            remapped_path("/n/dirty/y.md", "/n/dir", "/n/new"),
            "/n/dirty/y.md"
        );
        assert_eq!(
            remapped_path("/other/z.md", "/n/dir", "/n/new"),
            "/other/z.md"
        );
    }

    #[test]
    fn reveal_label_follows_the_platform() {
        use crate::platform::Os;
        assert_eq!(super::reveal_label_for(Os::Mac), "Reveal in Finder");
        assert_eq!(
            super::reveal_label_for(Os::Windows),
            "Show in File Explorer"
        );
        assert_eq!(super::reveal_label_for(Os::Linux), "Show in File Manager");
        assert_eq!(reveal_label(), super::reveal_label_for(Os::current()));
    }
}

#[cfg(test)]
mod window_chrome_integration_tests {
    use super::*;

    #[test]
    fn app_menus_defines_expected_top_level_menus_on_all_platforms() {
        let menus = app_menus();
        let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
        assert_eq!(names, ["Zyplus", "File", "Edit", "View", "Window"]);
    }

    #[test]
    fn initial_theme_defaults_to_system_migrates_legacy_glass_and_keeps_valid_ids() {
        assert_eq!(initial_theme(None), "system");
        assert_eq!(initial_theme(Some("")), "system");
        assert_eq!(initial_theme(Some("unknown-theme")), "system");
        // The legacy "glass" theme id is now the always-on glass setting.
        assert_eq!(initial_theme(Some("glass")), "system");
        assert_eq!(initial_theme(Some("system")), "system");
        assert_eq!(initial_theme(Some("dark")), "dark");
        assert_eq!(initial_theme(Some("mocha")), "mocha");
    }

    #[test]
    fn slider_value_maps_pointer_to_range_and_clamps() {
        // Track from x=100, 200 wide, value range 0.5..=1.5.
        assert_eq!(slider_value(100.0, 100.0, 200.0, 0.5, 1.5), 0.5);
        assert_eq!(slider_value(200.0, 100.0, 200.0, 0.5, 1.5), 1.0);
        assert_eq!(slider_value(300.0, 100.0, 200.0, 0.5, 1.5), 1.5);
        // Outside the track clamps to the ends.
        assert_eq!(slider_value(-50.0, 100.0, 200.0, 0.5, 1.5), 0.5);
        assert_eq!(slider_value(900.0, 100.0, 200.0, 0.5, 1.5), 1.5);
        // A track that was never painted gives the minimum.
        assert_eq!(slider_value(150.0, 0.0, 0.0, 0.5, 1.5), 0.5);
    }

    #[test]
    fn glass_description_names_platform_blur_mechanism() {
        assert!(glass_description(platform::Os::Mac)
            .contains("Liquid Glass on macOS 26+, vibrancy blur on older macOS"));
        assert!(glass_description(platform::Os::Windows).contains("Acrylic"));
        let linux = glass_description(platform::Os::Linux);
        assert!(linux.contains("compositor blur"));
        assert!(linux.contains("KDE blur protocol"));
        assert!(linux.contains("opaque on X11"));
    }
}
