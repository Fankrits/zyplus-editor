//! The app's own artwork: the embedded asset source for the logo, and the Dock
//! icon for runs that are not inside a `.app` bundle (a bundle gets its icon
//! from `Info.plist`, so there this is a harmless no-op replacement).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

const LOGO_SVG: &[u8] = include_bytes!("../assets/logo.svg");
#[cfg(target_os = "macos")]
const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
#[cfg(all(target_os = "macos", debug_assertions))]
const ICON_DEV_PNG: &[u8] = include_bytes!("../assets/icon-dev.png");

/// Embedded Hugeicons SVGs, exported by `scripts/export-gpui-icons.ts`.
const ICONS: &[(&str, &[u8])] = &[
    (
        "icons/alert-circle.svg",
        include_bytes!("../assets/icons/alert-circle.svg"),
    ),
    (
        "icons/alert01.svg",
        include_bytes!("../assets/icons/alert01.svg"),
    ),
    (
        "icons/arrow-down01.svg",
        include_bytes!("../assets/icons/arrow-down01.svg"),
    ),
    (
        "icons/arrow-right01.svg",
        include_bytes!("../assets/icons/arrow-right01.svg"),
    ),
    (
        "icons/arrow-up01.svg",
        include_bytes!("../assets/icons/arrow-up01.svg"),
    ),
    (
        "icons/cancel01.svg",
        include_bytes!("../assets/icons/cancel01.svg"),
    ),
    (
        "icons/center-focus.svg",
        include_bytes!("../assets/icons/center-focus.svg"),
    ),
    (
        "icons/chart01.svg",
        include_bytes!("../assets/icons/chart01.svg"),
    ),
    (
        "icons/check-list.svg",
        include_bytes!("../assets/icons/check-list.svg"),
    ),
    (
        "icons/checkmark-circle02.svg",
        include_bytes!("../assets/icons/checkmark-circle02.svg"),
    ),
    (
        "icons/clipboard.svg",
        include_bytes!("../assets/icons/clipboard.svg"),
    ),
    (
        "icons/code-square.svg",
        include_bytes!("../assets/icons/code-square.svg"),
    ),
    (
        "icons/column-delete.svg",
        include_bytes!("../assets/icons/column-delete.svg"),
    ),
    (
        "icons/column-insert.svg",
        include_bytes!("../assets/icons/column-insert.svg"),
    ),
    (
        "icons/copy01.svg",
        include_bytes!("../assets/icons/copy01.svg"),
    ),
    (
        "icons/delete02.svg",
        include_bytes!("../assets/icons/delete02.svg"),
    ),
    (
        "icons/external-link.svg",
        include_bytes!("../assets/icons/external-link.svg"),
    ),
    (
        "icons/file-add.svg",
        include_bytes!("../assets/icons/file-add.svg"),
    ),
    (
        "icons/file-export.svg",
        include_bytes!("../assets/icons/file-export.svg"),
    ),
    (
        "icons/file-text.svg",
        include_bytes!("../assets/icons/file-text.svg"),
    ),
    (
        "icons/file01.svg",
        include_bytes!("../assets/icons/file01.svg"),
    ),
    (
        "icons/floppy-disk.svg",
        include_bytes!("../assets/icons/floppy-disk.svg"),
    ),
    (
        "icons/full-screen.svg",
        include_bytes!("../assets/icons/full-screen.svg"),
    ),
    (
        "icons/folder-add.svg",
        include_bytes!("../assets/icons/folder-add.svg"),
    ),
    (
        "icons/folder-open.svg",
        include_bytes!("../assets/icons/folder-open.svg"),
    ),
    (
        "icons/folder01.svg",
        include_bytes!("../assets/icons/folder01.svg"),
    ),
    (
        "icons/heading01.svg",
        include_bytes!("../assets/icons/heading01.svg"),
    ),
    (
        "icons/heading02.svg",
        include_bytes!("../assets/icons/heading02.svg"),
    ),
    (
        "icons/heading03.svg",
        include_bytes!("../assets/icons/heading03.svg"),
    ),
    (
        "icons/image01.svg",
        include_bytes!("../assets/icons/image01.svg"),
    ),
    (
        "icons/information-circle.svg",
        include_bytes!("../assets/icons/information-circle.svg"),
    ),
    (
        "icons/keyboard.svg",
        include_bytes!("../assets/icons/keyboard.svg"),
    ),
    (
        "icons/left-to-right-list-bullet.svg",
        include_bytes!("../assets/icons/left-to-right-list-bullet.svg"),
    ),
    (
        "icons/left-to-right-list-number.svg",
        include_bytes!("../assets/icons/left-to-right-list-number.svg"),
    ),
    (
        "icons/link01.svg",
        include_bytes!("../assets/icons/link01.svg"),
    ),
    ("icons/undo.svg", include_bytes!("../assets/icons/undo.svg")),
    ("icons/redo.svg", include_bytes!("../assets/icons/redo.svg")),
    (
        "icons/text-format.svg",
        include_bytes!("../assets/icons/text-format.svg"),
    ),
    (
        "icons/compact.svg",
        include_bytes!("../assets/icons/compact.svg"),
    ),
    ("icons/sort.svg", include_bytes!("../assets/icons/sort.svg")),
    (
        "icons/transform.svg",
        include_bytes!("../assets/icons/transform.svg"),
    ),
    (
        "icons/expand-all.svg",
        include_bytes!("../assets/icons/expand-all.svg"),
    ),
    (
        "icons/collapse-all.svg",
        include_bytes!("../assets/icons/collapse-all.svg"),
    ),
    (
        "icons/replace.svg",
        include_bytes!("../assets/icons/replace.svg"),
    ),
    (
        "icons/repair.svg",
        include_bytes!("../assets/icons/repair.svg"),
    ),
    (
        "icons/list-tree.svg",
        include_bytes!("../assets/icons/list-tree.svg"),
    ),
    (
        "icons/minus-sign.svg",
        include_bytes!("../assets/icons/minus-sign.svg"),
    ),
    (
        "icons/more-horizontal.svg",
        include_bytes!("../assets/icons/more-horizontal.svg"),
    ),
    (
        "icons/multiplication-sign.svg",
        include_bytes!("../assets/icons/multiplication-sign.svg"),
    ),
    (
        "icons/paint-board.svg",
        include_bytes!("../assets/icons/paint-board.svg"),
    ),
    (
        "icons/pdf01.svg",
        include_bytes!("../assets/icons/pdf01.svg"),
    ),
    (
        "icons/pencil-edit01.svg",
        include_bytes!("../assets/icons/pencil-edit01.svg"),
    ),
    (
        "icons/plus-sign.svg",
        include_bytes!("../assets/icons/plus-sign.svg"),
    ),
    (
        "icons/puzzle.svg",
        include_bytes!("../assets/icons/puzzle.svg"),
    ),
    (
        "icons/quote-down.svg",
        include_bytes!("../assets/icons/quote-down.svg"),
    ),
    (
        "icons/row-delete.svg",
        include_bytes!("../assets/icons/row-delete.svg"),
    ),
    (
        "icons/row-insert.svg",
        include_bytes!("../assets/icons/row-insert.svg"),
    ),
    (
        "icons/search-add.svg",
        include_bytes!("../assets/icons/search-add.svg"),
    ),
    (
        "icons/search-minus.svg",
        include_bytes!("../assets/icons/search-minus.svg"),
    ),
    (
        "icons/search01.svg",
        include_bytes!("../assets/icons/search01.svg"),
    ),
    (
        "icons/settings01.svg",
        include_bytes!("../assets/icons/settings01.svg"),
    ),
    (
        "icons/sidebar-left.svg",
        include_bytes!("../assets/icons/sidebar-left.svg"),
    ),
    (
        "icons/source-code.svg",
        include_bytes!("../assets/icons/source-code.svg"),
    ),
    (
        "icons/table01.svg",
        include_bytes!("../assets/icons/table01.svg"),
    ),
    (
        "icons/text-bold.svg",
        include_bytes!("../assets/icons/text-bold.svg"),
    ),
    (
        "icons/text-font.svg",
        include_bytes!("../assets/icons/text-font.svg"),
    ),
    (
        "icons/text-italic.svg",
        include_bytes!("../assets/icons/text-italic.svg"),
    ),
    (
        "icons/text-strikethrough.svg",
        include_bytes!("../assets/icons/text-strikethrough.svg"),
    ),
    (
        "icons/tick02.svg",
        include_bytes!("../assets/icons/tick02.svg"),
    ),
    (
        "icons/trash.svg",
        include_bytes!("../assets/icons/trash.svg"),
    ),
    (
        "icons/unlink01.svg",
        include_bytes!("../assets/icons/unlink01.svg"),
    ),
];

/// Path the logo is registered under, for `gpui::svg().path(..)`.
pub const LOGO_PATH: &str = "logo.svg";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == LOGO_PATH {
            return Ok(Some(Cow::Borrowed(LOGO_SVG)));
        }
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// Whether `exe` sits inside an `.app` bundle, which supplies its own icon (`icon.icns`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn is_in_app_bundle(exe: &std::path::Path) -> bool {
    exe.components().any(|part| {
        part.as_os_str()
            .to_str()
            .is_some_and(|s| s.ends_with(".app"))
    })
}

/// Choose the Dock icon bytes for an unbundled macOS run: debug builds show the
/// visibly badged dev icon so `cargo run` is never confused with an installed
/// release bundle.
#[cfg_attr(not(all(target_os = "macos", debug_assertions)), allow(dead_code))]
fn select_dock_icon<'a>(debug_assertions: bool, release: &'a [u8], dev: &'a [u8]) -> &'a [u8] {
    if debug_assertions {
        dev
    } else {
        release
    }
}

#[cfg(target_os = "macos")]
fn dock_icon_bytes() -> &'static [u8] {
    #[cfg(debug_assertions)]
    {
        select_dock_icon(cfg!(debug_assertions), ICON_PNG, ICON_DEV_PNG)
    }
    #[cfg(not(debug_assertions))]
    {
        ICON_PNG
    }
}

/// Replace the generic executable icon in the Dock and the app switcher. Only an
/// unbundled run (`cargo run`) needs this: decoding the PNG into an NSImage costs
/// several MB that a bundled app, which already has its `.icns`, never needs.
#[allow(unexpected_cfgs)]
#[cfg(target_os = "macos")]
pub fn set_dock_icon() {
    use cocoa::appkit::{NSApp, NSImage};
    use cocoa::base::{id, nil};
    use cocoa::foundation::NSData;
    use objc::{msg_send, sel, sel_impl};

    if std::env::current_exe().is_ok_and(|exe| is_in_app_bundle(&exe)) {
        return;
    }

    let icon_png = dock_icon_bytes();

    // SAFETY: called on the main thread inside `Application::run`, with a
    // buffer that lives for the whole program; AppKit copies the bytes.
    unsafe {
        let data = NSData::dataWithBytes_length_(
            nil,
            icon_png.as_ptr() as *const std::ffi::c_void,
            icon_png.len() as u64,
        );
        let image: id = <id as NSImage>::initWithData_(NSImage::alloc(nil), data);
        if image != nil {
            let app = NSApp();
            let _: () = msg_send![app, setApplicationIconImage: image];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_dock_icon() {}

/// A Hugeicon by its kebab-case file name (`"settings01"`), as a sized,
/// tinted SVG. Strokes are 1.5 wide in the 24px design grid.
pub fn icon(name: &str, size: f32) -> gpui::Svg {
    use gpui::{px, Styled};
    gpui::svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_shrink_0()
}

#[cfg(test)]
mod bundle_tests {
    use super::{is_in_app_bundle, select_dock_icon};
    use std::path::Path;

    #[test]
    fn only_executables_inside_an_app_bundle_count_as_bundled() {
        assert!(is_in_app_bundle(Path::new(
            "/Applications/Zyplus.app/Contents/MacOS/zyplus-gpui"
        )));
        assert!(!is_in_app_bundle(Path::new(
            "/Users/me/dev/zyplus/target/debug/zyplus-gpui"
        )));
        assert!(!is_in_app_bundle(Path::new(
            "/opt/apps/zyplus.application/bin/zyplus"
        )));
    }

    #[test]
    fn dock_icon_selection_uses_dev_variant_in_debug_builds_only() {
        let release = b"release-icon";
        let dev = b"dev-icon";
        assert_eq!(select_dock_icon(true, release, dev), dev);
        assert_eq!(select_dock_icon(false, release, dev), release);
    }

    #[cfg(all(target_os = "macos", debug_assertions))]
    #[test]
    fn debug_macos_dock_icon_is_distinct_png() {
        let bytes = super::dock_icon_bytes();
        assert_eq!(bytes, super::ICON_DEV_PNG);
        assert_ne!(super::ICON_DEV_PNG, super::ICON_PNG);
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
