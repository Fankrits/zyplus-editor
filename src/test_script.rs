//! Debug-only scripted input for the Zyplus window.
//!
//! Start a debug build with `ZYPLUS_TEST_SCRIPT=/path/to/script.txt` and the
//! window runs the script once it has started. Release builds do not contain
//! this module. One command per line; `#` starts a comment; blank lines are
//! skipped.
//!
//! Keys and mouse events go through gpui's own dispatch path
//! (`Window::dispatch_keystroke` and `Window::dispatch_event`), so keymaps,
//! actions, focus, and the input handler run exactly as they do for a user.
//! Nothing is poked into editor state directly, except the read-only dumps.
//!
//! Commands:
//!
//! ```text
//! type <text>               one keystroke per character; \n presses enter, \t presses tab
//! key <keystroke>           e.g. key cmd-b, key shift-left, key enter, key cmd-alt-1
//! click <x> <y>             left click at window-local logical px
//! dblclick <x> <y>          double click
//! triple <x> <y>            triple click
//! shiftclick <x> <y>        click with shift held
//! cmdclick <x> <y>          click with cmd held (opens a link)
//! drag <x1> <y1> <x2> <y2>  press, move, release
//! scroll <x> <y> <dy>       wheel by dy px; positive scrolls down
//! clip <text>               sets the clipboard (\n = newline)
//! paste-html <file> [plain] feeds an HTML file through the rich paste path (\n = newline in plain)
//! wait <ms>                 pause before the next command
//! shot <file.png>           window capture (see below)
//! dump <file>               writes the active tab's text (rich source in Rich mode)
//! dumpclip <file>           writes the clipboard text
//! state <file>              writes key=value lines: path, mode, focus, rich state
//! echo <text>               logs a marker line
//! focus <editor|query|replace|tree>  moves keyboard focus (find bar fields, sidebar tree)
//! rich-action <name>        runs a rich overlay or fold command (bold, slash-N, code-lang [lang], image-width <n>, fold <line>, unfold <line>, fold-all, unfold-all)
//! image-path <path>         applies an image path to the active rich editor
//! paste-image <path>        puts an image file on the rich editor's paste path
//! drop-files <path>...      drops external file paths onto the active rich editor
//! click-row <path> [shift|cmd]  a click on a sidebar row (select, then open or toggle); shift extends, cmd toggles
//! drop-rows <folder>|<slot|into>|<path>|...  drops sidebar rows on a folder at a slot among its entries (a move or a reorder)
//! menu-run <label>          runs an item of the open context menu (disabled items do nothing)
//! replace-all               runs the find bar's Replace All (same call as its button)
//! json <command>            drives the active JSON view: select|select-add|select-range <path>, undo, redo,
//!                           copy, cut, paste, delete, duplicate, insert value|object|array, convert
//!                           object|array|value, extract, menu <label>, drop <from;from> <target> <slot>,
//!                           sort <path> <property|-> <asc|desc>, transform <path> <language> <query>,
//!                           search/next/prev/replace/replace-all, edit-value|edit-key <path> <text>, ...
//!                           (paths are `0/2/1`, or `root`; `state` then reports `json_*` lines)
//! menu <x> <y> actions      opens the tab bar's ⋯ menu at x, y
//! menu <x> <y> tab <path>   opens a tab's right-click menu
//! menu <x> <y> row <path>   opens a sidebar row's right-click menu
//! menu <x> <y> tree         opens the empty-tree-area menu
//! settings <section>        opens Settings on general|appearance|extensions|shortcuts|about, or sets `glass-opacity <0.3-1.0>`
//! dialog delete <path>      opens the delete confirmation for a path
//! dialog unsaved <path>     opens the unsaved-changes dialog for a tab
//! dialog confirm            presses the open delete dialog's Delete button
//! update check|download|action  the About update button's calls (action presses the shown button)
//! fullscreen open           presses the first chart or Mermaid diagram's full-screen button (a real click)
//! fullscreen wheel <x> <y> <lines> [ctrl]  zoom by wheel lines (ctrl: trackpad pixels with Ctrl held)
//! fullscreen scroll <dx> <dy>    two-finger scroll (pan) over the viewer
//! fullscreen drag <x1> <y1> <x2> <y2>  drag in the viewer
//! fullscreen dblclick <x> <y>    double click in the viewer
//! zoom <factor>             sets the editor font zoom (0.7..=2.0)
//! quit                      exits the app
//! ```
//!
//! Each command is logged to stderr as `[script] line N: <command>`, so the log
//! shows how far a run got.
//!
//! `shot` captures one window with `screencapture -l <id>` (macOS only; ignored
//! on other platforms). The id comes from a helper named by `ZYPLUS_TEST_WINID`;
//! the helper gets the process id as its only argument and prints the window
//! number (`tools/winid.swift` in the project is one). Without the helper, `shot`
//! captures the whole screen.

use std::process::Command;
use std::time::Duration;

use gpui::{
    point, px, App, AppContext, AsyncApp, ClipboardItem, Context, Entity, Focusable, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
    TouchPhase, WindowHandle,
};

use crate::platform::Os;
use crate::rich_editor::RichEditor;
use crate::{Modal, SettingsSection, Zyplus};

#[derive(Clone, Debug)]
enum Cmd {
    Type(String),
    Key(String),
    Click {
        x: f32,
        y: f32,
        count: usize,
        shift: bool,
        cmd: bool,
    },
    Drag {
        from: (f32, f32),
        to: (f32, f32),
    },
    Scroll {
        x: f32,
        y: f32,
        dy: f32,
    },
    Clip(String),
    PasteHtml {
        path: String,
        plain: String,
    },
    Wait(u64),
    Shot(String),
    Dump(String),
    DumpClip(String),
    State(String),
    Echo(String),
    Focus(String),
    /// Runs an overlay command by name (see `rich_overlay::OverlayCmd::from_name`).
    RichAction(String),
    /// Replaces the active image url or inserts an image with the given path.
    ImagePath(String),
    /// Reads an image file and runs the rich editor's clipboard-image paste path.
    PasteImage(String),
    /// Drops one or more external paths onto the active rich editor.
    DropFiles(Vec<String>),
    /// Opens a context menu by name (`actions`, `tab <path>`, `row <path>`).
    Menu(String),
    ClickRow(String),
    DropRows(String),
    MenuRun(String),
    Settings(String),
    Dialog(String),
    Update(String),
    ReplaceAll,
    /// A command for the active JSON view (`json <command>`; see `JsonView::test_command`).
    Json(String),
    /// Full-screen viewer commands (`open`, `wheel`, `scroll`, `drag`, `dblclick`).
    Fullscreen(String),
    Zoom(f32),
    Quit,
}

/// Parses a script. Errors name the line that failed.
fn parse(text: &str) -> Result<Vec<(usize, Cmd)>, String> {
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (word, rest) = match trimmed.split_once(' ') {
            Some((word, rest)) => (word, rest),
            None => (trimmed, ""),
        };
        let num = |s: &str| -> Result<f32, String> {
            s.trim()
                .parse::<f32>()
                .map_err(|_| format!("line {line_no}: expected a number, got {s:?}"))
        };
        let pair = |rest: &str| -> Result<(f32, f32), String> {
            let mut it = rest.split_whitespace();
            let x = num(it.next().unwrap_or(""))?;
            let y = num(it.next().unwrap_or(""))?;
            Ok((x, y))
        };
        let cmd = match word {
            "type" => Cmd::Type(unescape(rest)),
            "key" => Cmd::Key(rest.trim().to_string()),
            "click" | "dblclick" | "triple" | "shiftclick" | "cmdclick" => {
                let (x, y) = pair(rest)?;
                Cmd::Click {
                    x,
                    y,
                    count: match word {
                        "dblclick" => 2,
                        "triple" => 3,
                        _ => 1,
                    },
                    shift: word == "shiftclick",
                    cmd: word == "cmdclick",
                }
            }
            "drag" => {
                let v: Vec<f32> = rest.split_whitespace().map(num).collect::<Result<_, _>>()?;
                if v.len() != 4 {
                    return Err(format!("line {line_no}: drag takes four numbers"));
                }
                Cmd::Drag {
                    from: (v[0], v[1]),
                    to: (v[2], v[3]),
                }
            }
            "scroll" => {
                let v: Vec<f32> = rest.split_whitespace().map(num).collect::<Result<_, _>>()?;
                if v.len() != 3 {
                    return Err(format!("line {line_no}: scroll takes x y dy"));
                }
                Cmd::Scroll {
                    x: v[0],
                    y: v[1],
                    dy: v[2],
                }
            }
            "clip" => Cmd::Clip(unescape(rest)),
            "paste-html" => {
                let trimmed = rest.trim_start();
                let (path, plain) = match trimmed.split_once(' ') {
                    Some((path, plain)) => (path.trim().to_string(), unescape(plain)),
                    None => (trimmed.trim().to_string(), String::new()),
                };
                if path.is_empty() {
                    return Err(format!("line {line_no}: paste-html requires a file path"));
                }
                Cmd::PasteHtml { path, plain }
            }
            "wait" => Cmd::Wait(
                rest.trim()
                    .parse()
                    .map_err(|_| format!("line {line_no}: wait takes milliseconds"))?,
            ),
            "shot" => Cmd::Shot(rest.trim().to_string()),
            "dump" => Cmd::Dump(rest.trim().to_string()),
            "dumpclip" => Cmd::DumpClip(rest.trim().to_string()),
            "state" => Cmd::State(rest.trim().to_string()),
            "echo" => Cmd::Echo(rest.to_string()),
            "focus" => Cmd::Focus(rest.trim().to_string()),
            "rich-action" => Cmd::RichAction(rest.trim().to_string()),
            "image-path" => Cmd::ImagePath(rest.trim().to_string()),
            "paste-image" => Cmd::PasteImage(rest.trim().to_string()),
            "drop-files" => {
                let paths = split_script_args(rest);
                if paths.is_empty() {
                    return Err(format!(
                        "line {line_no}: drop-files takes at least one path"
                    ));
                }
                Cmd::DropFiles(paths)
            }
            "menu" => Cmd::Menu(rest.trim().to_string()),
            "click-row" => Cmd::ClickRow(rest.trim().to_string()),
            "drop-rows" => Cmd::DropRows(rest.trim().to_string()),
            "menu-run" => Cmd::MenuRun(rest.trim().to_string()),
            "settings" => Cmd::Settings(rest.trim().to_string()),
            "dialog" => Cmd::Dialog(rest.trim().to_string()),
            "update" => Cmd::Update(rest.trim().to_string()),
            "replace-all" => Cmd::ReplaceAll,
            "json" => Cmd::Json(rest.trim().to_string()),
            "fullscreen" => Cmd::Fullscreen(rest.trim().to_string()),
            "zoom" => Cmd::Zoom(num(rest)?),
            "quit" => Cmd::Quit,
            other => return Err(format!("line {line_no}: unknown command {other:?}")),
        };
        out.push((line_no, cmd));
    }
    Ok(out)
}

/// `\n` and `\t` escapes, so a script can type multi-line text on one line.
fn unescape(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\t", "\t")
}

/// Splits space-separated arguments while respecting `"..."` and `'...'` quotes.
fn split_script_args(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
                in_token = true;
            }
            Some(_) => {
                cur.push(ch);
                in_token = true;
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                in_token = true;
            }
            None if ch.is_whitespace() => {
                if in_token {
                    out.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            None => {
                cur.push(ch);
                in_token = true;
            }
        }
    }
    if in_token {
        out.push(cur);
    }
    out
}

/// Starts the script if `ZYPLUS_TEST_SCRIPT` is set. Called once, after the
/// main window opens.
pub fn spawn(handle: WindowHandle<Zyplus>, cx: &mut App) {
    let Ok(path) = std::env::var("ZYPLUS_TEST_SCRIPT") else {
        return;
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("[script] cannot read {path}: {err}");
            return;
        }
    };
    let commands = match parse(&text) {
        Ok(commands) => commands,
        Err(err) => {
            eprintln!("[script] {err}");
            return;
        }
    };
    eprintln!("[script] {} commands from {path}", commands.len());
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(900))
            .await;
        let _ = handle.update(cx, |root, window, cx| root.focus_editor(window, cx));
        for (line, cmd) in commands {
            eprintln!("[script] line {line}: {cmd:?}");
            let quit = matches!(cmd, Cmd::Quit);
            execute(&cmd, handle, cx).await;
            if quit {
                return;
            }
            // Let a frame render between commands, as a user's events would be spaced.
            cx.background_executor()
                .timer(Duration::from_millis(40))
                .await;
        }
        eprintln!("[script] done");
    })
    .detach();
}

async fn execute(cmd: &Cmd, handle: WindowHandle<Zyplus>, cx: &mut AsyncApp) {
    match cmd {
        Cmd::Type(text) => {
            for ch in text.chars() {
                match ch {
                    '\n' => key(handle, cx, "enter"),
                    '\t' => key(handle, cx, "tab"),
                    ch => {
                        let stroke = Keystroke {
                            modifiers: Modifiers::default(),
                            key: ch.to_string(),
                            key_char: Some(ch.to_string()),
                        };
                        dispatch_key(handle, cx, stroke);
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(4))
                    .await;
            }
        }
        Cmd::Key(spec) => key(handle, cx, spec),
        Cmd::Click {
            x,
            y,
            count,
            shift,
            cmd,
        } => {
            let modifiers = Modifiers {
                shift: *shift,
                platform: *cmd && Os::current() == Os::Mac,
                control: *cmd && Os::current() != Os::Mac,
                ..Modifiers::default()
            };
            let position = point(px(*x), px(*y));
            for n in 1..=*count {
                mouse_down(handle, cx, position, n, modifiers);
                mouse_up(handle, cx, position, n, modifiers);
            }
        }
        Cmd::Drag { from, to } => {
            let p0 = point(px(from.0), px(from.1));
            let p1 = point(px(to.0), px(to.1));
            mouse_down(handle, cx, p0, 1, Modifiers::default());
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            rich_mouse(
                handle,
                cx,
                Mouse::Move(MouseMoveEvent {
                    position: p1,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }),
            );
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            mouse_up(handle, cx, p1, 1, Modifiers::default());
        }
        Cmd::Scroll { x, y, dy } => rich_mouse(
            handle,
            cx,
            Mouse::Wheel(ScrollEvent {
                position: point(px(*x), px(*y)),
                // gpui reports a downward wheel as negative y; the script says dy > 0 is down.
                delta: ScrollDelta::Pixels(point(px(0.0), px(-*dy))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: Default::default(),
            }),
        ),
        Cmd::Clip(text) => {
            let text = text.clone();
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        }
        Cmd::PasteHtml { path, plain } => {
            let html = match std::fs::read_to_string(path) {
                Ok(html) => html,
                Err(err) => {
                    eprintln!("[script] paste-html cannot read {path}: {err}");
                    return;
                }
            };
            let plain = plain.clone();
            let _ = cx.update_window(handle.into(), |view, _window, cx| {
                let rich = view
                    .downcast::<Zyplus>()
                    .ok()
                    .and_then(|root| root.read(cx).test_rich());
                if let Some(rich) = rich {
                    rich.update(cx, |editor, cx| editor.test_paste_html(&html, &plain, cx));
                } else {
                    eprintln!("[script] paste-html ignored: active tab is not in Rich mode");
                }
            });
        }
        Cmd::Wait(ms) => {
            cx.background_executor()
                .timer(Duration::from_millis(*ms))
                .await;
        }
        Cmd::Shot(path) => {
            // Let the last edit reach the screen first.
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            shot(path);
        }
        Cmd::Dump(path) => {
            let text = handle
                .update(cx, |root, _, cx| root.test_source(cx))
                .ok()
                .flatten()
                .unwrap_or_default();
            write_file(path, &text);
        }
        Cmd::DumpClip(path) => {
            let text = cx
                .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .unwrap_or_default();
            write_file(path, &text);
        }
        Cmd::State(path) => {
            let text = handle
                .update(cx, |root, window, cx| root.test_state(window, cx))
                .unwrap_or_else(|err| format!("error={err}\n"));
            write_file(path, &text);
        }
        Cmd::Echo(text) => eprintln!("[script] echo: {text}"),
        Cmd::Focus(target) => {
            let target = target.clone();
            let _ = cx.update_window(handle.into(), |view, window, cx| {
                if let Ok(root) = view.downcast::<Zyplus>() {
                    root.update(cx, |root, cx| root.test_focus(&target, window, cx));
                }
            });
        }
        Cmd::Fullscreen(spec) => {
            if spec == "open" {
                let opened = cx
                    .update_window(handle.into(), |view, window, cx| {
                        let root = view.downcast::<Zyplus>().ok()?;
                        let rich = root.read(cx).test_rich()?;
                        Some(rich.update(cx, |rich, cx| rich.test_open_fullscreen(window, cx)))
                    })
                    .ok()
                    .flatten();
                if opened != Some(true) {
                    eprintln!("[script] fullscreen open: no chart or diagram on screen");
                }
            } else {
                let spec = spec.clone();
                let _ = handle.update(cx, |root, _, cx| root.test_fullscreen(&spec, cx));
            }
        }
        Cmd::Json(spec) => {
            let spec = spec.clone();
            let _ = cx.update_window(handle.into(), |view, window, cx| {
                let json = view
                    .downcast::<Zyplus>()
                    .ok()
                    .and_then(|root| root.read(cx).test_json());
                if let Some(json) = json {
                    json.update(cx, |view, cx| view.test_command(&spec, window, cx));
                } else {
                    eprintln!("[script] json: the active tab is not a JSON file");
                }
            });
        }
        Cmd::ReplaceAll => {
            let _ = handle.update(cx, |root, _, cx| root.replace_all(cx));
        }
        Cmd::Menu(spec) => {
            let spec = spec.clone();
            let _ = handle.update(cx, |root, _, cx| root.test_menu(&spec, cx));
        }
        Cmd::ClickRow(path) => {
            let path = path.clone();
            let _ = cx.update_window(handle.into(), |view, window, cx| {
                if let Ok(root) = view.downcast::<Zyplus>() {
                    root.update(cx, |root, cx| root.test_click_row(&path, window, cx));
                }
            });
        }
        Cmd::DropRows(spec) => {
            let spec = spec.clone();
            let _ = handle.update(cx, |root, _, cx| root.test_drop_rows(&spec, cx));
        }
        Cmd::MenuRun(label) => {
            let label = label.clone();
            let _ = cx.update_window(handle.into(), |view, window, cx| {
                if let Ok(root) = view.downcast::<Zyplus>() {
                    root.update(cx, |root, cx| root.test_menu_run(&label, window, cx));
                }
            });
        }
        Cmd::Settings(name) => {
            let name = name.clone();
            let _ = handle.update(cx, |root, _, cx| root.test_settings(&name, cx));
        }
        Cmd::Zoom(factor) => {
            let factor = *factor;
            let _ = handle.update(cx, |root, _, cx| root.set_editor_zoom_for_test(factor, cx));
        }
        Cmd::Dialog(spec) => {
            let spec = spec.clone();
            let _ = handle.update(cx, |root, window, cx| root.test_dialog(&spec, window, cx));
        }
        Cmd::Update(sub) => {
            let sub = sub.clone();
            let _ = handle.update(cx, |root, _, cx| root.test_update(&sub, cx));
        }
        Cmd::RichAction(name) => {
            let name = name.clone();
            let _ = cx.update_window(handle.into(), |view, window, cx| {
                let rich = view
                    .downcast::<Zyplus>()
                    .ok()
                    .and_then(|root| root.read(cx).test_rich());
                if let Some(rich) = rich {
                    rich.update(cx, |editor, cx| {
                        if let Some(arg) = name.strip_prefix("image-width ") {
                            if !editor.test_set_image_width(arg, cx) {
                                eprintln!("[script] bad image-width action {name:?}");
                            }
                        } else if !editor.test_fold_action(&name, cx)
                            && !editor.overlay_action(&name, window, cx)
                        {
                            eprintln!("[script] unknown rich action {name:?}");
                        }
                    });
                }
            });
        }
        Cmd::ImagePath(path_str) => {
            let path = std::path::PathBuf::from(path_str);
            let _ = cx.update_window(handle.into(), |view, _window, cx| {
                let rich = view
                    .downcast::<Zyplus>()
                    .ok()
                    .and_then(|root| root.read(cx).test_rich());
                if let Some(rich) = rich {
                    rich.update(cx, |editor, cx| {
                        editor.apply_image_path(&path, cx);
                    });
                }
            });
        }
        Cmd::PasteImage(path_str) => {
            let path = std::path::PathBuf::from(path_str);
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let format = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .and_then(crate::rich_images::image_format_from_ext)
                        .unwrap_or(gpui::ImageFormat::Png);
                    let item = ClipboardItem::new_image(&gpui::Image::from_bytes(format, bytes));
                    let _ = cx.update_window(handle.into(), |view, _window, cx| {
                        let rich = view
                            .downcast::<Zyplus>()
                            .ok()
                            .and_then(|root| root.read(cx).test_rich());
                        if let Some(rich) = rich {
                            rich.update(cx, |editor, cx| {
                                editor.try_paste_clipboard_image(&item, cx);
                            });
                        }
                    });
                }
                Err(err) => eprintln!("[script] paste-image cannot read {}: {err}", path.display()),
            }
        }
        Cmd::DropFiles(paths) => {
            let paths: Vec<std::path::PathBuf> =
                paths.iter().map(std::path::PathBuf::from).collect();
            let _ = cx.update_window(handle.into(), |view, _window, cx| {
                let rich = view
                    .downcast::<Zyplus>()
                    .ok()
                    .and_then(|root| root.read(cx).test_rich());
                if let Some(rich) = rich {
                    rich.update(cx, |editor, cx| {
                        editor.drop_image_files(&paths, None, cx);
                    });
                }
            });
        }
        Cmd::Quit => {
            cx.update(|cx| cx.quit());
        }
    }
}

/// Translates macOS-style script key specs (such as `cmd-s`, `cmd-alt-right`,
/// `cmd-down`) to the real binding for `os`. Identity on macOS.
pub(crate) fn translate_key_spec(os: Os, spec: &str) -> String {
    if os == Os::Mac {
        return spec.to_string();
    }
    let Ok(mut stroke) = Keystroke::parse_with_os(spec, gpui::OperatingSystem::Mac) else {
        return spec.to_string();
    };
    if !stroke.modifiers.platform {
        return spec.to_string();
    }
    stroke.modifiers.platform = false;
    match (stroke.modifiers.alt, stroke.key.as_str()) {
        (true, "right") => {
            stroke.modifiers.alt = false;
            stroke.modifiers.control = true;
            stroke.key = "pagedown".to_string();
        }
        (true, "left") => {
            stroke.modifiers.alt = false;
            stroke.modifiers.control = true;
            stroke.key = "pageup".to_string();
        }
        (false, "up") => {
            stroke.modifiers.control = true;
            stroke.key = "home".to_string();
        }
        (false, "down") => {
            stroke.modifiers.control = true;
            stroke.key = "end".to_string();
        }
        (false, "left") => {
            stroke.key = "home".to_string();
        }
        (false, "right") => {
            stroke.key = "end".to_string();
        }
        _ => {
            stroke.modifiers.control = true;
        }
    }
    stroke.unparse(gpui::OperatingSystem::Mac)
}

fn key(handle: WindowHandle<Zyplus>, cx: &mut AsyncApp, spec: &str) {
    let translated = translate_key_spec(Os::current(), spec);
    match Keystroke::parse_with_os(&translated, gpui::OperatingSystem::Mac) {
        Ok(stroke) => dispatch_key(handle, cx, stroke),
        Err(err) => eprintln!("[script] bad keystroke {spec:?} ({translated:?}): {err}"),
    }
}

/// Sends a key through the window's real dispatch. This goes through
/// `update_window`, not `WindowHandle::update`, because dispatch updates the
/// root view itself and that view must not already be leased.
fn dispatch_key(handle: WindowHandle<Zyplus>, cx: &mut AsyncApp, stroke: Keystroke) {
    let _ = cx.update_window(handle.into(), |_, window, cx| {
        window.dispatch_keystroke(stroke, cx);
    });
}

/// A mouse event for the rich editor. gpui's own `dispatch_event` returns a
/// crate-private type, so the rich editor's element handlers are called
/// directly with the same event values the platform would deliver.
enum Mouse {
    Down(MouseDownEvent),
    Up(MouseUpEvent),
    Move(MouseMoveEvent),
    Wheel(ScrollEvent),
}

fn rich_mouse(handle: WindowHandle<Zyplus>, cx: &mut AsyncApp, event: Mouse) {
    let result = cx.update_window(handle.into(), |view, window, cx| {
        let Ok(root) = view.downcast::<Zyplus>() else {
            return false;
        };
        let Some(rich) = root.read(cx).test_rich() else {
            return false;
        };
        rich.update(cx, |editor, cx| match &event {
            Mouse::Down(e) => editor.on_mouse_down(e, window, cx),
            Mouse::Up(e) => editor.on_mouse_up(e, window, cx),
            Mouse::Move(e) => editor.on_mouse_move(e, window, cx),
            Mouse::Wheel(e) => editor.on_scroll_wheel(e, window, cx),
        });
        true
    });
    if !matches!(result, Ok(true)) {
        eprintln!("[script] mouse event ignored: the active tab is not in Rich mode");
    }
}

fn mouse_down(
    handle: WindowHandle<Zyplus>,
    cx: &mut AsyncApp,
    position: gpui::Point<gpui::Pixels>,
    click_count: usize,
    modifiers: Modifiers,
) {
    rich_mouse(
        handle,
        cx,
        Mouse::Down(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        }),
    );
}

fn mouse_up(
    handle: WindowHandle<Zyplus>,
    cx: &mut AsyncApp,
    position: gpui::Point<gpui::Pixels>,
    click_count: usize,
    modifiers: Modifiers,
) {
    rich_mouse(
        handle,
        cx,
        Mouse::Up(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count,
        }),
    );
}

fn shot(path: &str) {
    if Os::current() != Os::Mac {
        eprintln!("[script] shot is only supported on macOS; skipping {path}");
        return;
    }
    let pid = std::process::id().to_string();
    let window_id = std::env::var("ZYPLUS_TEST_WINID")
        .ok()
        .and_then(|helper| Command::new(helper).arg(&pid).output().ok())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|id| !id.is_empty());
    let mut cmd = Command::new("screencapture");
    cmd.arg("-x").arg("-o");
    match &window_id {
        Some(id) => {
            cmd.arg("-l").arg(id);
        }
        None => eprintln!("[script] no ZYPLUS_TEST_WINID; capturing the full screen"),
    }
    match cmd.arg(path).status() {
        Ok(status) if status.success() => eprintln!("[script] shot {path} (window {window_id:?})"),
        Ok(status) => eprintln!("[script] screencapture failed: {status}"),
        Err(err) => eprintln!("[script] screencapture did not start: {err}"),
    }
}

fn write_file(path: &str, text: &str) {
    if let Err(err) = std::fs::write(path, text) {
        eprintln!("[script] cannot write {path}: {err}");
    }
}

impl Zyplus {
    /// Opens a context menu at window-local `x y`: `actions`, `tab <path>` or
    /// `row <path>`. Mirrors the mouse handlers, which scripted clicks can't reach.
    fn test_menu(&mut self, spec: &str, cx: &mut Context<Self>) {
        let mut parts = spec.split_whitespace();
        let (Some(x), Some(y), Some(kind)) = (parts.next(), parts.next(), parts.next()) else {
            eprintln!("[script] menu takes: x y actions|tab <path>|row <path>");
            return;
        };
        let rest = parts.collect::<Vec<_>>().join(" ");
        let (Ok(x), Ok(y)) = (x.parse::<f32>(), y.parse::<f32>()) else {
            eprintln!("[script] menu position must be numbers");
            return;
        };
        let items = match kind {
            "actions" => self.actions_menu(),
            "tab" => self.tab_menu(&rest),
            "tree" => self.tree_area_menu(),
            "row" => {
                let is_folder = std::path::Path::new(&rest).is_dir();
                let is_root = self.roots.iter().any(|root| root == &rest);
                self.row_menu(&rest, is_folder, is_root)
            }
            other => {
                eprintln!("[script] unknown menu {other:?}");
                return;
            }
        };
        self.open_menu(x, y, items, cx);
    }

    /// A single left click on a sidebar row: focus the tree, select the row, then
    /// open a file (when the tree opens that type) or toggle a folder.
    fn test_click_row(&mut self, spec: &str, window: &mut gpui::Window, cx: &mut Context<Self>) {
        // `<path>` or `<path> shift|cmd` (paths may contain spaces, so look at the tail).
        let (path, modifiers) = match spec.rsplit_once(' ') {
            Some((path, "shift")) => (
                path,
                gpui::Modifiers {
                    shift: true,
                    ..Default::default()
                },
            ),
            Some((path, "cmd")) => (
                path,
                gpui::Modifiers {
                    #[cfg(target_os = "macos")]
                    platform: true,
                    #[cfg(not(target_os = "macos"))]
                    control: true,
                    ..Default::default()
                },
            ),
            _ => (spec, gpui::Modifiers::default()),
        };
        let Some(row) = crate::tree::visible_rows(&self.tree, &self.open_folders)
            .into_iter()
            .find(|row| row.id == path)
        else {
            eprintln!("[script] click-row: no visible row {path:?}");
            return;
        };
        self.refocus_editor = false;
        window.focus(&self.tree_focus, cx);
        if !self.click_row(path, &modifiers, cx) {
            cx.notify();
            return;
        }
        if row.is_folder {
            self.toggle_folder(path, cx);
        } else if crate::nav::tree_opens(&row.name, |id| self.extension_enabled(id)) {
            self.open_document(path, Some(window), cx);
        }
        cx.notify();
    }

    /// `<folder>|<slot or into>|<path>|<path>...`: what dropping those rows on the
    /// folder does, through the same call a real drop makes.
    fn test_drop_rows(&mut self, spec: &str, cx: &mut Context<Self>) {
        let mut parts = spec.split('|');
        let (Some(folder), Some(slot)) = (parts.next(), parts.next()) else {
            eprintln!("[script] drop-rows: expected <folder>|<slot|into>|<paths...>");
            return;
        };
        let slot = slot.trim().parse::<usize>().ok();
        let dragged: Vec<String> = parts.map(str::to_string).collect();
        self.move_into(&dragged, folder, slot, cx);
        self.open_folder(folder, cx);
    }

    /// Runs the open context menu's item with this label, like a click on it.
    /// Disabled items do nothing, as they do on screen.
    fn test_menu_run(&mut self, label: &str, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(item) = self
            .menu
            .as_ref()
            .and_then(|menu| menu.items.iter().find(|item| item.label == label).cloned())
        else {
            eprintln!("[script] menu-run: no open menu item {label:?}");
            return;
        };
        if item.disabled {
            eprintln!("[script] menu-run: {label:?} is disabled");
            return;
        }
        self.run_menu(item.action, window, cx);
    }

    /// Opens a confirmation dialog: `delete <path>` or `unsaved <path>`.
    fn test_dialog(&mut self, spec: &str, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let (kind, path) = spec.split_once(' ').unwrap_or((spec, ""));
        if kind == "confirm" {
            // The open delete dialog's Delete button.
            self.confirm_delete(window, cx);
            return;
        }
        self.dialog_error = None;
        self.modal = match kind {
            "delete" => Some(Modal::Delete {
                paths: vec![path.to_string()],
                is_folder: false,
            }),
            "unsaved" => Some(Modal::Unsaved {
                path: path.to_string(),
            }),
            other => {
                eprintln!("[script] unknown dialog {other:?}");
                return;
            }
        };
        cx.notify();
    }

    /// Opens Settings on the named section, or sets the Glass opacity (`glass-opacity <n>`).
    fn test_settings(&mut self, name: &str, cx: &mut Context<Self>) {
        let section = match name {
            "general" => SettingsSection::General,
            "appearance" => SettingsSection::Appearance,
            "extensions" => SettingsSection::Extensions,
            "shortcuts" => SettingsSection::Shortcuts,
            "about" => SettingsSection::About,
            other if other.starts_with("glass-opacity ") => {
                match other["glass-opacity ".len()..].trim().parse::<f32>() {
                    Ok(value) => self.apply_glass_opacity(value, cx),
                    Err(_) => eprintln!("[script] bad glass-opacity {other:?}"),
                }
                return;
            }
            other => {
                eprintln!("[script] unknown settings section {other:?}");
                return;
            }
        };
        self.open_settings(section, cx);
    }

    /// `update check|download|action`: the same calls the About panel makes.
    /// `action` presses whatever single button the panel shows now.
    fn test_update(&mut self, sub: &str, cx: &mut Context<Self>) {
        match sub {
            "check" => self.check_for_updates(cx),
            "download" => self.download_update(cx),
            "action" => self.update_action(cx),
            other => eprintln!("[script] unknown update command {other:?}"),
        }
    }

    /// The rich editor of the active tab, when that tab is in Rich mode.
    /// `fullscreen wheel|scroll|drag|dblclick ...`: drives the full-screen viewer's
    /// handlers with the same events the window would send.
    pub(crate) fn test_fullscreen(&mut self, spec: &str, cx: &mut Context<Self>) {
        let nums: Vec<f32> = spec
            .split_whitespace()
            .skip(1)
            .filter_map(|s| s.parse().ok())
            .collect();
        let word = spec.split_whitespace().next().unwrap_or("");
        let at = |x: f32, y: f32| point(px(x), px(y));
        let ctrl = spec.contains("ctrl");
        match (word, nums.as_slice()) {
            ("wheel", [x, y, lines, ..]) => {
                let (position, delta, modifiers) = if ctrl {
                    (
                        at(*x, *y),
                        ScrollDelta::Pixels(point(px(0.0), px(*lines))),
                        Modifiers {
                            control: true,
                            ..Default::default()
                        },
                    )
                } else {
                    (
                        at(*x, *y),
                        ScrollDelta::Lines(point(0.0, *lines)),
                        Modifiers::default(),
                    )
                };
                let event = ScrollEvent {
                    position,
                    delta,
                    modifiers,
                    touch_phase: TouchPhase::Moved,
                    source: Default::default(),
                };
                self.fs_wheel(&event, cx);
            }
            ("scroll", [dx, dy, ..]) => {
                let event = ScrollEvent {
                    position: at(400.0, 300.0),
                    delta: ScrollDelta::Pixels(point(px(*dx), px(*dy))),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                    source: Default::default(),
                };
                self.fs_wheel(&event, cx);
            }
            ("dblclick", [x, y, ..]) => {
                let event = MouseDownEvent {
                    button: MouseButton::Left,
                    position: at(*x, *y),
                    modifiers: Modifiers::default(),
                    click_count: 2,
                    first_mouse: false,
                };
                self.fs_mouse_down(&event, cx);
            }
            ("drag", [x1, y1, x2, y2, ..]) => {
                let down = MouseDownEvent {
                    button: MouseButton::Left,
                    position: at(*x1, *y1),
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                };
                self.fs_mouse_down(&down, cx);
                let mv = MouseMoveEvent {
                    position: at(*x2, *y2),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                };
                self.fs_mouse_move(&mv, cx);
                if let Some(viewer) = self.fullscreen.as_mut() {
                    viewer.release();
                }
            }
            _ => eprintln!("[script] unknown fullscreen command {spec:?}"),
        }
    }

    pub(crate) fn test_json(&self) -> Option<Entity<crate::json_view::JsonView>> {
        match &self.active_tab()?.view {
            crate::TabView::Json(view) => Some(view.clone()),
            _ => None,
        }
    }

    pub(crate) fn test_rich(&self) -> Option<Entity<RichEditor>> {
        let tab = self.active_tab()?;
        if tab.is_rich() {
            tab.rich.clone()
        } else {
            None
        }
    }

    /// The text of the active tab as the user sees it: the rich editor's source
    /// in Rich mode, otherwise the tab's mirrored content.
    pub(crate) fn test_source(&self, cx: &App) -> Option<String> {
        let tab = self.active_tab()?;
        if tab.is_rich() {
            if let Some(rich) = &tab.rich {
                return Some(rich.read(cx).text().to_string());
            }
        }
        Some(tab.content.clone())
    }

    /// Moves focus to one of the editors (or find-bar fields) by name.
    pub(crate) fn test_focus(
        &mut self,
        target: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.refocus_editor = false;
        let field = match (target, &self.find) {
            ("replace", Some(find)) => Some(find.replace.read(cx).focus_handle(cx)),
            ("query", Some(find)) => Some(find.query.read(cx).focus_handle(cx)),
            ("tree", _) => Some(self.tree_focus.clone()),
            _ => None,
        };
        match field {
            Some(handle) => window.focus(&handle, cx),
            None => self.focus_editor(window, cx),
        }
    }

    /// Key=value lines describing what the window shows, for assertions.
    pub(crate) fn test_state(&self, window: &gpui::Window, cx: &App) -> String {
        let mut out = String::new();
        let tab = self.active_tab();
        out.push_str(&format!("active={}\n", tab.map_or("", |t| t.path.as_str())));
        out.push_str(&format!("mode={}\n", tab.map_or("", |t| t.mode.as_str())));
        out.push_str(&format!("dirty={}\n", tab.is_some_and(|t| t.dirty)));
        out.push_str(&format!("tabs={}\n", self.tabs.len()));
        if let Some(tab) = tab {
            if let Some(rich) = &tab.rich {
                let rich = rich.read(cx);
                out.push_str(&format!(
                    "rich_focused={}\n",
                    rich.focus_handle(cx).is_focused(window)
                ));
                out.push_str(&rich.state_summary());
            }
        }
        if let Some(crate::TabView::Json(view)) = tab.map(|t| &t.view) {
            out.push_str(&view.read(cx).state_summary(cx));
        }
        out.push_str(&format!("find_open={}\n", self.find.is_some()));
        out.push_str(&format!(
            "modal={}\n",
            match &self.modal {
                None => "none",
                Some(Modal::Rename { .. }) => "rename",
                Some(Modal::NewFolder { .. }) => "new-folder",
                Some(Modal::Delete { .. }) => "delete",
                Some(Modal::Unsaved { .. }) => "unsaved",
                Some(Modal::Settings { .. }) => "settings",
            }
        ));
        out.push_str(&format!(
            "modal_paths={}\n",
            match &self.modal {
                Some(Modal::Delete { paths, .. }) => paths.join("|"),
                _ => String::new(),
            }
        ));
        out.push_str(&format!("menu_open={}\n", self.menu.is_some()));
        out.push_str(&format!("welcome={}\n", self.welcome));
        out.push_str(&format!("quitting={}\n", self.quitting));
        out.push_str(&format!("roots={}\n", self.roots.len()));
        out.push_str(&format!(
            "error={}\n",
            self.error
                .as_ref()
                .map_or(String::new(), |e| e.to_string().replace('\n', " "))
        ));
        out.push_str(&format!(
            "notice={}\n",
            self.notice
                .as_ref()
                .map_or(String::new(), |n| n.to_string().replace('\n', " "))
        ));
        out.push_str(&format!(
            "focus_on_shell={}\n",
            self.focus.is_focused(window)
        ));
        if let Some(find) = &self.find {
            out.push_str(&format!("find_query={}\n", find.query_text));
            out.push_str(&format!("find_index={}\n", find.index));
            out.push_str(&format!("find_total={}\n", find.matches.len()));
            out.push_str(&format!(
                "find_query_focused={}\n",
                find.query.read(cx).focus_handle(cx).is_focused(window)
            ));
            out.push_str(&format!(
                "find_replace_focused={}\n",
                find.replace.read(cx).focus_handle(cx).is_focused(window)
            ));
        }
        if let Some(searchable) = self.active_searchable(cx) {
            let sel = searchable.selection(cx);
            out.push_str(&format!("selection={}..{}\n", sel.start, sel.end));
        }
        out.push_str(&format!(
            "tab_focused={}\n",
            tab.is_some_and(|t| t.focus_handle(cx).is_focused(window))
        ));
        out.push_str(&format!(
            "tree_focused={}\n",
            self.tree_focus.is_focused(window)
        ));
        out.push_str(&format!(
            "tree_cursor={}\n",
            self.sel.focus().unwrap_or_default()
        ));
        out.push_str(&format!(
            "tree_selected={}\n",
            self.sel.ids().iter().cloned().collect::<Vec<_>>().join("|")
        ));
        let menu: Vec<String> = self
            .menu
            .as_ref()
            .map(|menu| {
                menu.items
                    .iter()
                    .map(|item| format!("{}{}", item.label, if item.disabled { "!" } else { "" }))
                    .collect()
            })
            .unwrap_or_default();
        out.push_str(&format!("menu={}\n", menu.join("|")));
        out.push_str(&format!(
            "tree_rows={}\n",
            self.tree_rows()
                .iter()
                .map(|row| row.name.clone())
                .collect::<Vec<_>>()
                .join("|")
        ));
        out.push_str(&format!("sidebar_collapsed={}\n", self.sidebar_collapsed));
        out.push_str(&format!("theme={}\n", self.theme_name));
        out.push_str(&format!("glass={}\n", self.effective_glass()));
        out.push_str(&format!("glass_opacity={:.2}\n", self.glass_opacity));
        out.push_str(&format!("editor_zoom={:.2}\n", self.editor_zoom()));
        out.push_str(&format!(
            "native_glass={}\n",
            self.native_glass.is_visible()
        ));
        let modal = match &self.modal {
            Some(Modal::Rename { .. }) => "rename",
            Some(Modal::NewFolder { .. }) => "new-folder",
            Some(Modal::Delete { .. }) => "delete",
            Some(Modal::Unsaved { .. }) => "unsaved",
            Some(Modal::Settings { .. }) => "settings",
            None => "",
        };
        out.push_str(&format!("modal={modal}\n"));
        match &self.fullscreen {
            Some(viewer) => out.push_str(&format!(
                "fullscreen=open zoom={:.3} dx={:.1} dy={:.1}\n",
                viewer.view.zoom, viewer.view.dx, viewer.view.dy
            )),
            None => out.push_str("fullscreen=closed\n"),
        }
        let panel = self.update_status.panel_view();
        out.push_str(&format!("update={}\n", self.update_status.kind()));
        out.push_str(&format!("update_button={}\n", panel.button));
        out.push_str(&format!("update_text={}\n", panel.text.replace('\n', " ")));
        out.push_str(&format!(
            "update_pill={}\n",
            self.update_status.pill_label().unwrap_or_default()
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use super::*;

    #[test]
    fn translate_key_spec_is_identity_on_mac_and_maps_bindings_elsewhere() {
        let cases = [
            ("cmd-s", "ctrl-s"),
            ("cmd-shift-s", "ctrl-shift-s"),
            ("cmd-alt-f", "ctrl-alt-f"),
            ("cmd-,", "ctrl-,"),
            ("cmd-/", "ctrl-/"),
            ("cmd-up", "ctrl-home"),
            ("cmd-down", "ctrl-end"),
            ("shift-cmd-up", "ctrl-shift-home"),
            ("shift-cmd-down", "ctrl-shift-end"),
            ("cmd-left", "home"),
            ("cmd-right", "end"),
            ("shift-cmd-left", "shift-home"),
            ("shift-cmd-right", "shift-end"),
            ("cmd-alt-right", "ctrl-pagedown"),
            ("cmd-alt-left", "ctrl-pageup"),
            ("enter", "enter"),
            ("escape", "escape"),
            ("shift-left", "shift-left"),
            ("f2", "f2"),
            ("delete", "delete"),
        ];

        for (mac_spec, non_mac_spec) in cases {
            assert_eq!(translate_key_spec(Os::Mac, mac_spec), mac_spec);
            for os in [Os::Windows, Os::Linux] {
                let got = translate_key_spec(os, mac_spec);
                assert_eq!(
                    Keystroke::parse_with_os(&got, gpui::OperatingSystem::Mac).unwrap(),
                    Keystroke::parse_with_os(non_mac_spec, gpui::OperatingSystem::Mac).unwrap(),
                    "{os:?}: {mac_spec:?} -> {got:?} (expected {non_mac_spec:?})"
                );
            }
        }
    }

    #[test]
    fn every_e2e_scenario_key_spec_translates_to_a_bound_key_on_all_platforms() {
        let scenarios_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/e2e/scenarios");
        let mut specs = HashSet::new();
        for entry in std::fs::read_dir(&scenarios_dir).expect("read scripts/e2e/scenarios") {
            let script = entry.expect("dir entry").path().join("script.txt");
            if !script.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&script).expect("read scenario script");
            for (_, cmd) in parse(&text).expect("parse scenario script") {
                if let Cmd::Key(spec) = cmd {
                    specs.insert(spec);
                }
            }
        }
        assert!(
            specs.len() >= 15,
            "expected at least 15 unique key specs across e2e scenarios, got {}",
            specs.len()
        );

        for os in [Os::Mac, Os::Windows, Os::Linux] {
            let bound: HashSet<Keystroke> = crate::keymap::all_bindings(os)
                .iter()
                .map(|b| b.keystrokes()[0].inner().clone())
                .collect();
            for spec in &specs {
                let translated = translate_key_spec(os, spec);
                let stroke = Keystroke::parse_with_os(&translated, gpui::OperatingSystem::Mac)
                    .unwrap_or_else(|err| {
                        panic!(
                            "{os:?}: translated {spec:?} -> {translated:?} failed to parse: {err}"
                        )
                    });
                assert!(
                    bound.contains(&stroke),
                    "{os:?}: e2e key spec {spec:?} translated to {translated:?} ({stroke:?}) is not bound"
                );
            }
        }
    }
}
