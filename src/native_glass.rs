//! Native macOS 26+ Liquid Glass (`NSGlassEffectView`) backdrop beneath the
//! GPUI Metal surface.
//!
//! gpui 0.2.2's `WindowBackgroundAppearance::Blurred` creates an
//! `NSVisualEffectView` with `NSVisualEffectMaterial::Selection`, which has no
//! `CABackdropLayer` on macOS 27 and leaves the window see-through without blur.
//! When `NSGlassEffectView` is available, we instead set the GPUI window to
//! `Transparent` and insert a native `NSGlassEffectView` directly below GPUI's
//! `NSView` in the content view, matching the full window bounds.
//!
//! Non-macOS targets compile a zero-cost stub where [`supported`] is `false`.

use gpui::Window;

#[cfg(target_os = "macos")]
mod macos {
    use cocoa::appkit::{NSViewHeightSizable, NSViewWidthSizable};
    use cocoa::foundation::NSRect;
    use gpui::Window;
    use objc::runtime::{Class, Object, NO, YES};
    use objc::{msg_send, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    const NS_WINDOW_BELOW: isize = -1;

    pub fn supported() -> bool {
        Class::get("NSGlassEffectView").is_some()
    }

    struct GlassView {
        view: *mut Object,
        hidden: bool,
        dark: Option<bool>,
    }

    impl Drop for GlassView {
        #[allow(unexpected_cfgs)]
        fn drop(&mut self) {
            // SAFETY: `self.view` is an owned (+1 retain) NSGlassEffectView
            // created on the main thread in `NativeGlass::sync`. Removing it
            // from its superview (if still attached) and releasing our retain
            // balances `alloc`/`initWithFrame:`.
            unsafe {
                let _: () = msg_send![self.view, removeFromSuperview];
                let _: () = msg_send![self.view, release];
            }
        }
    }

    #[derive(Default)]
    pub struct NativeGlass {
        view: Option<GlassView>,
    }

    impl NativeGlass {
        #[allow(unexpected_cfgs)]
        pub fn sync(&mut self, window: &Window, visible: bool, dark: bool) {
            if !supported() {
                return;
            }
            let hidden = !visible;
            if let Some(glass) = self.view.as_mut() {
                if glass.hidden == hidden && glass.dark == Some(dark) {
                    return;
                }
                // SAFETY: called on the main thread during GPUI render;
                // `glass.view` is a live `NSGlassEffectView` owned by `self`.
                unsafe {
                    if glass.dark != Some(dark) {
                        set_appearance(glass.view, dark);
                        glass.dark = Some(dark);
                    }
                    if glass.hidden != hidden {
                        let _: () = msg_send![glass.view, setHidden: if hidden { YES } else { NO }];
                        glass.hidden = hidden;
                    }
                }
                return;
            }
            if hidden {
                return;
            }

            let Ok(handle) = HasWindowHandle::window_handle(window) else {
                return;
            };
            let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
                return;
            };
            let Some(glass_class) = Class::get("NSGlassEffectView") else {
                return;
            };

            // SAFETY: called on the main thread with a live AppKit `NSView`
            // borrowed from GPUI's window. All pointers are checked for null
            // before use, and ownership of the allocated view is transferred
            // to `GlassView` whose `Drop` removes and releases it.
            unsafe {
                let gpui = handle.ns_view.as_ptr() as *mut Object;
                if gpui.is_null() {
                    return;
                }
                let parent: *mut Object = msg_send![gpui, superview];
                if parent.is_null() {
                    return;
                }
                let frame: NSRect = msg_send![gpui, frame];
                let view: *mut Object = msg_send![glass_class, alloc];
                if view.is_null() {
                    return;
                }
                let view: *mut Object = msg_send![view, initWithFrame: frame];
                if view.is_null() {
                    return;
                }
                let _: () = msg_send![
                    view,
                    setAutoresizingMask: NSViewWidthSizable | NSViewHeightSizable
                ];
                let _: () = msg_send![view, setCornerRadius: 0.0f64];
                set_appearance(view, dark);
                let _: () = msg_send![
                    parent,
                    addSubview: view
                    positioned: NS_WINDOW_BELOW
                    relativeTo: gpui
                ];
                self.view = Some(GlassView {
                    view,
                    hidden: false,
                    dark: Some(dark),
                });
            }
        }

        #[cfg(debug_assertions)]
        pub fn is_visible(&self) -> bool {
            self.view.as_ref().is_some_and(|v| !v.hidden)
        }
    }

    #[allow(unexpected_cfgs)]
    unsafe fn set_appearance(view: *mut Object, dark: bool) {
        let Some(ns_string_cls) = Class::get("NSString") else {
            return;
        };
        let Some(ns_appearance_cls) = Class::get("NSAppearance") else {
            return;
        };
        let name = if dark {
            c"NSAppearanceNameDarkAqua"
        } else {
            c"NSAppearanceNameAqua"
        };
        let s: *mut Object = msg_send![ns_string_cls, stringWithUTF8String: name.as_ptr()];
        if s.is_null() {
            return;
        }
        let look: *mut Object = msg_send![ns_appearance_cls, appearanceNamed: s];
        if !look.is_null() {
            let _: () = msg_send![view, setAppearance: look];
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod stub {
    use gpui::Window;

    pub fn supported() -> bool {
        false
    }

    #[derive(Default)]
    pub struct NativeGlass;

    impl NativeGlass {
        pub fn sync(&mut self, _window: &Window, _visible: bool, _dark: bool) {}

        #[cfg(debug_assertions)]
        pub fn is_visible(&self) -> bool {
            false
        }
    }
}

#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(not(target_os = "macos"))]
use stub as imp;

/// Whether the current OS provides native macOS 26+ `NSGlassEffectView`.
pub fn supported() -> bool {
    imp::supported()
}

/// Manages a lazily-created native Liquid Glass view beneath the GPUI surface.
#[derive(Default)]
pub struct NativeGlass(imp::NativeGlass);

impl NativeGlass {
    /// Ensures the native glass view matches `visible` and `dark` appearance.
    /// Cheap no-op when nothing has changed or native glass is unsupported.
    pub fn sync(&mut self, window: &Window, visible: bool, dark: bool) {
        self.0.sync(window, visible, dark);
    }

    #[cfg(debug_assertions)]
    pub fn is_visible(&self) -> bool {
        self.0.is_visible()
    }
}
