//! Colours for the native app: the ten palettes the web build offers, with
//! light/dark system bases and an optional frosted-glass chrome overlay that
//! works with every palette.

use gpui::{rgb, Rgba, WindowAppearance};

/// Theme selected on a fresh install when no stored session theme exists.
pub const DEFAULT_THEME: &str = "system";
/// Range and default of the Glass opacity setting: the alpha of the frame wash
/// laid over the OS backdrop (lower shows more of the blur, higher is more solid).
pub const GLASS_OPACITY_MIN: f32 = 0.30;
pub const GLASS_OPACITY_MAX: f32 = 1.0;
pub const GLASS_OPACITY_DEFAULT: f32 = 0.82;

/// Clamps a stored or dragged opacity into range; NaN and infinity give the default.
pub fn clamp_glass_opacity(opacity: f32) -> f32 {
    if opacity.is_finite() {
        opacity.clamp(GLASS_OPACITY_MIN, GLASS_OPACITY_MAX)
    } else {
        GLASS_OPACITY_DEFAULT
    }
}

/// Translucent chrome alphas when Glass is enabled.
///
/// - On macOS 26+ with native Liquid Glass (`NSGlassEffectView`), light
///   palettes lay a `0.80` wash of `sidebar_bg` so dark text stays legible even
///   when the content behind the window is dark (a `0.10` wash measured 1.2:1
///   for muted text over a dark backdrop), while dark palettes lay a deep
///   `0.82` wash over the glass so light text stays legible over bright
///   wallpapers.
/// - On Windows (Acrylic), Linux Wayland (KDE blur), and macOS < 26
///   (`NSVisualEffectView`), gpui 0.2.2 cannot adjust the OS blur radius, so
///   the frostier `0.82` / `0.84` tint controls how opaque the chrome reads.
/// - Sidebar hover and selected row fills over glass use translucent `fg`
///   tints so rows stay legible without reading as opaque grey blocks.
pub const GLASS_NATIVE_FRAME_ALPHA_DARK: f32 = 0.82;
pub const GLASS_NATIVE_FRAME_ALPHA_LIGHT: f32 = 0.80;
pub const GLASS_FRAME_ALPHA_DARK: f32 = 0.82;
pub const GLASS_FRAME_ALPHA_LIGHT: f32 = 0.84;
pub const GLASS_SIDEBAR_HOVER_ALPHA: f32 = 0.045;
pub const GLASS_SIDEBAR_SELECTED_ALPHA: f32 = 0.072;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    /// Whether this resolved palette is a dark theme (used to pick glass tint
    /// alphas, overlay contrast, and native Liquid Glass appearance).
    pub dark: bool,
    pub bg: Rgba,
    pub surface: Rgba,
    pub fg: Rgba,
    pub muted: Rgba,
    pub border: Rgba,
    pub sidebar_bg: Rgba,
    /// Whether translucent window chrome and OS backdrop glass/blur are active.
    pub glass: bool,
    /// Outer window frame background (`sidebar_bg` when opaque; translucent
    /// `sidebar_bg` when Glass is on).
    pub frame_bg: Rgba,
    /// Sidebar panel background (`bg` when opaque; fully transparent alpha 0
    /// when Glass is on so the sidebar shares the exact same glass as the rest
    /// of the chrome with no separate card edge).
    pub sidebar_panel_bg: Rgba,
    /// Hover fill for rows and controls on the sidebar (`hover` when opaque;
    /// translucent `fg` tint when Glass is on).
    pub sidebar_hover: Rgba,
    /// Selected-row fill in the sidebar (`hover` when opaque; translucent `fg`
    /// tint when Glass is on).
    pub sidebar_selected: Rgba,
    pub hover: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub selection: Rgba,
    pub heading: Rgba,
    pub code: Rgba,
    pub quote: Rgba,
    pub danger: Rgba,
    pub warning: Rgba,
    pub cursor: Rgba,
    pub syntax: Syntax,
}

/// Token colours for code highlighting. Punctuation and plain text use `muted`
/// and `fg` from [`Theme`].
#[derive(Clone, Copy, Debug)]
pub struct Syntax {
    pub keyword: Rgba,
    pub string: Rgba,
    pub number: Rgba,
    pub comment: Rgba,
    pub function: Rgba,
    pub ty: Rgba,
    pub constant: Rgba,
    pub property: Rgba,
    pub tag: Rgba,
    pub attribute: Rgba,
    pub operator: Rgba,
}

impl Syntax {
    /// The syntax colours for a palette id; unknown ids use the light or dark base.
    fn for_palette(name: &str, dark: bool) -> Self {
        match name {
            "latte" => Self {
                keyword: rgb(0x8839ef),
                string: rgb(0x40a02b),
                number: rgb(0xfe640b),
                comment: rgb(0x8c8fa1),
                function: rgb(0x1e66f5),
                ty: rgb(0xdf8e1d),
                constant: rgb(0xfe640b),
                property: rgb(0x209fb5),
                tag: rgb(0xd20f39),
                attribute: rgb(0xdf8e1d),
                operator: rgb(0x179299),
            },
            "frappe" => Self {
                keyword: rgb(0xca9ee6),
                string: rgb(0xa6d189),
                number: rgb(0xef9f76),
                comment: rgb(0x838ba7),
                function: rgb(0x8caaee),
                ty: rgb(0xe5c890),
                constant: rgb(0xef9f76),
                property: rgb(0x85c1dc),
                tag: rgb(0xe78284),
                attribute: rgb(0xe5c890),
                operator: rgb(0x81c8be),
            },
            "macchiato" => Self {
                keyword: rgb(0xc6a0f6),
                string: rgb(0xa6da95),
                number: rgb(0xf5a97f),
                comment: rgb(0x8087a2),
                function: rgb(0x8aadf4),
                ty: rgb(0xeed49f),
                constant: rgb(0xf5a97f),
                property: rgb(0x7dc4e4),
                tag: rgb(0xed8796),
                attribute: rgb(0xeed49f),
                operator: rgb(0x8bd5ca),
            },
            "mocha" => Self {
                keyword: rgb(0xcba6f7),
                string: rgb(0xa6e3a1),
                number: rgb(0xfab387),
                comment: rgb(0x7f849c),
                function: rgb(0x89b4fa),
                ty: rgb(0xf9e2af),
                constant: rgb(0xfab387),
                property: rgb(0x89dceb),
                tag: rgb(0xf38ba8),
                attribute: rgb(0xf9e2af),
                operator: rgb(0x94e2d5),
            },
            "tokyo-night" | "tokyo-storm" => Self {
                keyword: rgb(0xbb9af7),
                string: rgb(0x9ece6a),
                number: rgb(0xff9e64),
                comment: rgb(0x565f89),
                function: rgb(0x7aa2f7),
                ty: rgb(0x2ac3de),
                constant: rgb(0xff9e64),
                property: rgb(0x7dcfff),
                tag: rgb(0xf7768e),
                attribute: rgb(0xe0af68),
                operator: rgb(0x89ddff),
            },
            "tokyo-day" => Self {
                keyword: rgb(0x9854f1),
                string: rgb(0x587539),
                number: rgb(0xb15c00),
                comment: rgb(0x848cb5),
                function: rgb(0x2e7de9),
                ty: rgb(0x007197),
                constant: rgb(0xb15c00),
                property: rgb(0x118c74),
                tag: rgb(0xf52a65),
                attribute: rgb(0x8c6c3e),
                operator: rgb(0x007197),
            },
            _ if dark => Self {
                keyword: rgb(0xc792ea),
                string: rgb(0x8fd3a8),
                number: rgb(0xf5b971),
                comment: rgb(0x7d7d78),
                function: rgb(0x6ba1ff),
                ty: rgb(0x6fd3d0),
                constant: rgb(0xf5b971),
                property: rgb(0x9cc8f0),
                tag: rgb(0xff6b5e),
                attribute: rgb(0xe6c07b),
                operator: rgb(0xb8b8b2),
            },
            _ => Self {
                keyword: rgb(0x9b2fae),
                string: rgb(0x2f7d5b),
                number: rgb(0xb35900),
                comment: rgb(0x8a8a84),
                function: rgb(0x2459c4),
                ty: rgb(0x0b6e7a),
                constant: rgb(0xb35900),
                property: rgb(0x1f5f8b),
                tag: rgb(0xc4342b),
                attribute: rgb(0xb35900),
                operator: rgb(0x4a4a46),
            },
        }
    }
}

/// One card of the appearance picker. `swatch` is `[background, surface, accent]`
/// from the `THEMES` table in `src/lib/theme.ts`, as `0xRRGGBB`; the picker paints
/// the miniature window from it.
pub struct ThemeOption {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub swatch: [u32; 3],
}

/// Picker order and grouping, matching the web `THEMES` table.
pub const THEMES: [ThemeOption; 10] = [
    ThemeOption {
        id: "system",
        label: "System",
        group: "Base",
        swatch: [0xffffff, 0x000000, 0x006fee],
    },
    ThemeOption {
        id: "light",
        label: "Light",
        group: "Base",
        swatch: [0xffffff, 0xf1f1f4, 0x006fee],
    },
    ThemeOption {
        id: "dark",
        label: "Dark",
        group: "Base",
        swatch: [0x18181b, 0x3f3f46, 0x63b3ff],
    },
    ThemeOption {
        id: "latte",
        label: "Latte",
        group: "Catppuccin",
        swatch: [0xeff1f5, 0xccd0da, 0x1e66f5],
    },
    ThemeOption {
        id: "frappe",
        label: "Frappé",
        group: "Catppuccin",
        swatch: [0x303446, 0x414559, 0x8caaee],
    },
    ThemeOption {
        id: "macchiato",
        label: "Macchiato",
        group: "Catppuccin",
        swatch: [0x24273a, 0x363a4f, 0x8aadf4],
    },
    ThemeOption {
        id: "mocha",
        label: "Mocha",
        group: "Catppuccin",
        swatch: [0x1e1e2e, 0x313244, 0x89b4fa],
    },
    ThemeOption {
        id: "tokyo-night",
        label: "Night",
        group: "Tokyo Night",
        swatch: [0x1a1b26, 0x292e42, 0x7aa2f7],
    },
    ThemeOption {
        id: "tokyo-storm",
        label: "Storm",
        group: "Tokyo Night",
        swatch: [0x24283b, 0x2f334d, 0x7aa2f7],
    },
    ThemeOption {
        id: "tokyo-day",
        label: "Day",
        group: "Tokyo Night",
        swatch: [0xe1e2e7, 0xc4c8da, 0x2e7de9],
    },
];

impl Theme {
    /// The palette for a stored theme id; unknown ids fall back to the system.
    pub fn for_name(name: &str, window: WindowAppearance) -> Self {
        let system_dark = matches!(
            window,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        match name {
            "system" | "" => {
                if system_dark {
                    Self::dark()
                } else {
                    Self::light()
                }
            }
            "light" => Self::light(),
            "dark" => Self::dark(),
            "latte" => Self::palette(
                "latte",
                false,
                rgb(0xeff1f5),
                rgb(0xe6e9ef),
                rgb(0x4c4f69),
                rgb(0x6c6f85),
                rgb(0xbcc0cc),
                rgb(0xccd0da),
                rgb(0x1e66f5),
                rgb(0xd20f39),
                rgb(0x40a02b),
            ),
            "frappe" => Self::palette(
                "frappe",
                true,
                rgb(0x303446),
                rgb(0x292c3c),
                rgb(0xc6d0f5),
                rgb(0xa5adce),
                rgb(0x414559),
                rgb(0x414559),
                rgb(0x8caaee),
                rgb(0xe78284),
                rgb(0xa6d189),
            ),
            "macchiato" => Self::palette(
                "macchiato",
                true,
                rgb(0x24273a),
                rgb(0x1e2030),
                rgb(0xcad3f5),
                rgb(0xa5adcb),
                rgb(0x363a4f),
                rgb(0x363a4f),
                rgb(0x8aadf4),
                rgb(0xed8796),
                rgb(0xa6da95),
            ),
            "mocha" => Self::palette(
                "mocha",
                true,
                rgb(0x1e1e2e),
                rgb(0x181825),
                rgb(0xcdd6f4),
                rgb(0xa6adc8),
                rgb(0x313244),
                rgb(0x313244),
                rgb(0x89b4fa),
                rgb(0xf38ba8),
                rgb(0xa6e3a1),
            ),
            "tokyo-night" => Self::palette(
                "tokyo-night",
                true,
                rgb(0x1a1b26),
                rgb(0x16161e),
                rgb(0xc0caf5),
                rgb(0x787c99),
                rgb(0x292e42),
                rgb(0x292e42),
                rgb(0x7aa2f7),
                rgb(0xf7768e),
                rgb(0x9ece6a),
            ),
            "tokyo-storm" => Self::palette(
                "tokyo-storm",
                true,
                rgb(0x24283b),
                rgb(0x1f2335),
                rgb(0xc0caf5),
                rgb(0x8b91b4),
                rgb(0x2f334d),
                rgb(0x2f334d),
                rgb(0x7aa2f7),
                rgb(0xf7768e),
                rgb(0x9ece6a),
            ),
            "tokyo-day" => Self::palette(
                "tokyo-day",
                false,
                rgb(0xe1e2e7),
                rgb(0xd5d6db),
                rgb(0x3760bf),
                rgb(0x6172b0),
                rgb(0xb6bac9),
                rgb(0xc4c8da),
                rgb(0x2e7de9),
                rgb(0xf52a65),
                rgb(0x587539),
            ),
            _ => {
                if system_dark {
                    Self::dark()
                } else {
                    Self::light()
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn palette(
        name: &str,
        dark: bool,
        bg: Rgba,
        surface_secondary: Rgba,
        fg: Rgba,
        muted: Rgba,
        border: Rgba,
        hover: Rgba,
        accent: Rgba,
        danger: Rgba,
        code: Rgba,
    ) -> Self {
        Self {
            dark,
            bg,
            surface: bg,
            fg,
            muted,
            border,
            sidebar_bg: surface_secondary,
            glass: false,
            frame_bg: surface_secondary,
            sidebar_panel_bg: bg,
            sidebar_hover: hover,
            sidebar_selected: hover,
            hover,
            accent,
            accent_soft: tint(accent, 0.16),
            selection: tint(accent, 0.22),
            heading: fg,
            code,
            quote: muted,
            danger,
            warning: if dark { rgb(0xe0af68) } else { rgb(0xdf8e1d) },
            cursor: fg,
            syntax: Syntax::for_palette(name, dark),
        }
    }

    /// Whether this resolved palette is a dark theme (drives glass tint alphas
    /// and the macOS Liquid Glass `NSAppearance`).
    pub const fn is_dark(&self) -> bool {
        self.dark
    }

    /// Applies or clears frosted translucent window chrome for this palette
    /// using the non-native (`Blurred`) tint curve (used by child views that
    /// only inspect `theme.glass` and by platforms without native Liquid Glass).
    pub fn with_glass(self, glass: bool) -> Self {
        self.with_glass_native(glass, false)
    }

    /// Applies or clears translucent window chrome for this palette.
    ///
    /// When `native` is true (macOS 26+ `NSGlassEffectView`), light palettes
    /// use [`GLASS_NATIVE_FRAME_ALPHA_LIGHT`] (`0.80`) so the wash stays legible over native Liquid Glass
    /// dominates, while dark palettes use [`GLASS_NATIVE_FRAME_ALPHA_DARK`]
    /// (`0.82`). Otherwise (`Blurred` on Windows, Linux Wayland, macOS < 26)
    /// [`GLASS_FRAME_ALPHA_LIGHT`] / [`GLASS_FRAME_ALPHA_DARK`] apply.
    ///
    /// Document and overlay colours (`bg`, `surface`, `sidebar_bg`) remain
    /// fully opaque. `sidebar_panel_bg` becomes fully transparent (alpha 0) so
    /// the sidebar shares the exact same glass surface as the rest of the
    /// chrome, and `sidebar_hover` / `sidebar_selected` switch to translucent
    /// `fg` tints so rows remain legible over glass.
    pub fn with_glass_native(self, glass: bool, native: bool) -> Self {
        if !glass {
            return self.into_opaque_chrome();
        }
        let frame_alpha = match (native, self.dark) {
            (true, true) => GLASS_NATIVE_FRAME_ALPHA_DARK,
            (true, false) => GLASS_NATIVE_FRAME_ALPHA_LIGHT,
            (false, true) => GLASS_FRAME_ALPHA_DARK,
            (false, false) => GLASS_FRAME_ALPHA_LIGHT,
        };
        Self {
            glass: true,
            frame_bg: tint(self.sidebar_bg, frame_alpha),
            sidebar_panel_bg: tint(self.sidebar_bg, 0.0),
            sidebar_hover: tint(self.fg, GLASS_SIDEBAR_HOVER_ALPHA),
            sidebar_selected: tint(self.fg, GLASS_SIDEBAR_SELECTED_ALPHA),
            ..self
        }
    }

    /// Overrides the alpha of the translucent frame wash (the Glass opacity
    /// setting). Does nothing when the palette is not in glass mode.
    pub fn with_frame_opacity(self, opacity: f32) -> Self {
        if !self.glass {
            return self;
        }
        Self {
            frame_bg: tint(self.frame_bg, clamp_glass_opacity(opacity)),
            ..self
        }
    }

    /// Degrades translucent chrome back to opaque colours when glass is off,
    /// the window is fullscreen, or the OS/display server cannot blur (e.g.
    /// Linux X11).
    pub fn into_opaque_chrome(self) -> Self {
        Self {
            glass: false,
            frame_bg: self.sidebar_bg,
            sidebar_panel_bg: self.bg,
            sidebar_hover: self.hover,
            sidebar_selected: self.hover,
            ..self
        }
    }

    /// Text colour for a label drawn on the accent fill (primary buttons).
    pub fn on_accent(&self) -> Rgba {
        readable_on(self.accent)
    }

    /// Text colour for a label drawn on the danger fill.
    pub fn on_danger(&self) -> Rgba {
        readable_on(self.danger)
    }

    /// The base light palette, used by "System" on a light desktop and "Light".
    ///
    /// The values are what the web build's HeroUI default theme resolves to
    /// (`node_modules/@heroui/styles/dist/themes/default/variables.css`, with
    /// `App.css` making the light canvas white). The HeroUI tokens are oklch;
    /// they were converted to sRGB with CSS gamut mapping. `accent` is
    /// `oklch(0.6204 0.195 253.83)`, which renders as #0485f7 (the swatch table
    /// uses #006fee; that is a rounder approximation, not the token).
    /// `accent_soft` and `selection` are the accent at HeroUI's 15% alpha.
    pub fn light() -> Self {
        let accent = rgb(0x0485f7);
        let bg = rgb(0xffffff);
        let sidebar_bg = rgb(0xefeff0);
        let hover = rgb(0xeaeaea);
        Self {
            dark: false,
            bg,
            surface: rgb(0xffffff),
            fg: rgb(0x18181b),
            muted: rgb(0x71717a),
            border: rgb(0xdedee0),
            sidebar_bg,
            glass: false,
            frame_bg: sidebar_bg,
            sidebar_panel_bg: bg,
            sidebar_hover: hover,
            sidebar_selected: hover,
            hover,
            accent,
            accent_soft: tint(accent, 0.15),
            selection: tint(accent, 0.15),
            heading: rgb(0x0f0f0e),
            code: rgb(0x2f7d5b),
            quote: rgb(0x77776f),
            danger: rgb(0xff383c),
            warning: rgb(0xf5a524),
            cursor: rgb(0x18181b),
            syntax: Syntax::for_palette("light", false),
        }
    }

    /// The base dark palette: HeroUI's `.dark` tokens. Its canvas is almost black
    /// (`oklch(12% ...)`), and each step up (surface, sidebar) is lighter.
    /// `accent` is the same token as in light, and `accent_soft` is at 12% alpha.
    pub fn dark() -> Self {
        let accent = rgb(0x0485f7);
        let bg = rgb(0x060607);
        let sidebar_bg = rgb(0x232325);
        let hover = rgb(0x27272a);
        Self {
            dark: true,
            bg,
            surface: rgb(0x18181b),
            fg: rgb(0xfcfcfc),
            muted: rgb(0x9f9fa9),
            border: rgb(0x28282c),
            sidebar_bg,
            glass: false,
            frame_bg: sidebar_bg,
            sidebar_panel_bg: bg,
            sidebar_hover: hover,
            sidebar_selected: hover,
            hover,
            accent,
            accent_soft: tint(accent, 0.12),
            selection: tint(accent, 0.12),
            heading: rgb(0xffffff),
            code: rgb(0x8fd3a8),
            quote: rgb(0x9a9a94),
            danger: rgb(0xdb3b3e),
            warning: rgb(0xf7b750),
            cursor: rgb(0xfcfcfc),
            syntax: Syntax::for_palette("dark", true),
        }
    }
}

/// White text on `fill`, unless that reads below 3:1 (pale palette accents such
/// as Catppuccin Mocha's), then near-black. The default blue keeps white.
pub fn readable_on(fill: Rgba) -> Rgba {
    let luminance = |c: Rgba| {
        let lin = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    };
    if 1.05 / (luminance(fill) + 0.05) >= 3.0 {
        rgb(0xffffff)
    } else {
        rgb(0x11111b)
    }
}

fn tint(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(color: Rgba) -> u32 {
        let channel = |c: f32| (c * 255.0).round() as u32;
        (channel(color.r) << 16) | (channel(color.g) << 8) | channel(color.b)
    }

    #[test]
    fn labels_on_accent_stay_readable_in_every_palette() {
        let contrast = |a: Rgba, b: Rgba| {
            let l = |c: Rgba| {
                let lin = |v: f32| {
                    if v <= 0.03928 {
                        v / 12.92
                    } else {
                        ((v + 0.055) / 1.055).powf(2.4)
                    }
                };
                0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
            };
            let (hi, lo) = (l(a).max(l(b)), l(a).min(l(b)));
            (hi + 0.05) / (lo + 0.05)
        };
        // The default blue keeps its white label.
        assert_eq!(hex(Theme::light().on_accent()), 0xffffff);
        for option in THEMES.iter() {
            let theme = Theme::for_name(option.id, WindowAppearance::Dark);
            assert!(
                contrast(theme.on_accent(), theme.accent) >= 3.0,
                "{} on_accent",
                option.id
            );
            assert!(
                contrast(theme.on_danger(), theme.danger) >= 3.0,
                "{} on_danger",
                option.id
            );
        }
    }

    #[test]
    fn base_palettes_match_the_web_tokens() {
        let light = Theme::light();
        assert_eq!(hex(light.bg), 0xffffff);
        assert_eq!(hex(light.surface), 0xffffff);
        assert_eq!(hex(light.sidebar_bg), 0xefeff0);
        assert_eq!(hex(light.fg), 0x18181b);
        assert_eq!(hex(light.muted), 0x71717a);
        assert_eq!(hex(light.border), 0xdedee0);
        assert_eq!(hex(light.hover), 0xeaeaea);
        assert_eq!(hex(light.accent), 0x0485f7);
        assert_eq!(hex(light.danger), 0xff383c);
        assert!((light.accent_soft.a - 0.15).abs() < 1e-3);

        let dark = Theme::dark();
        assert_eq!(hex(dark.bg), 0x060607);
        assert_eq!(hex(dark.surface), 0x18181b);
        assert_eq!(hex(dark.sidebar_bg), 0x232325);
        assert_eq!(hex(dark.fg), 0xfcfcfc);
        assert_eq!(hex(dark.muted), 0x9f9fa9);
        assert_eq!(hex(dark.border), 0x28282c);
        assert_eq!(hex(dark.hover), 0x27272a);
        assert_eq!(hex(dark.accent), 0x0485f7);
        assert_eq!(hex(dark.danger), 0xdb3b3e);
        assert!((dark.accent_soft.a - 0.12).abs() < 1e-3);
    }

    #[test]
    fn system_follows_the_window_appearance() {
        let light = Theme::for_name("system", WindowAppearance::Light);
        assert_eq!(hex(light.bg), 0xffffff);
        let dark = Theme::for_name("system", WindowAppearance::VibrantDark);
        assert_eq!(hex(dark.bg), 0x060607);
        // An unknown stored id falls back to the same resolution.
        let fallback = Theme::for_name("no-such-theme", WindowAppearance::Dark);
        assert_eq!(hex(fallback.bg), 0x060607);
    }

    #[test]
    fn picker_lists_the_web_themes_in_order_with_their_swatches() {
        let ids: Vec<&str> = THEMES.iter().map(|t| t.id).collect();
        assert_eq!(
            ids,
            [
                "system",
                "light",
                "dark",
                "latte",
                "frappe",
                "macchiato",
                "mocha",
                "tokyo-night",
                "tokyo-storm",
                "tokyo-day",
            ]
        );
        let groups: Vec<&str> = THEMES.iter().map(|t| t.group).collect();
        assert_eq!(groups[0], "Base");
        assert_eq!(groups[3], "Catppuccin");
        assert_eq!(groups[7], "Tokyo Night");
        assert_eq!(DEFAULT_THEME, "system");
        const { assert!(GLASS_OPACITY_MIN < GLASS_OPACITY_DEFAULT) };
        const { assert!(GLASS_OPACITY_DEFAULT <= GLASS_OPACITY_MAX) };
        assert_eq!(THEMES[0].id, DEFAULT_THEME);
        assert_eq!(THEMES[0].label, "System");
        // Spot-check against src/lib/theme.ts: [background, surface, accent].
        assert_eq!(THEMES[2].swatch, [0x18181b, 0x3f3f46, 0x63b3ff]);
        assert_eq!(THEMES[9].swatch, [0xe1e2e7, 0xc4c8da, 0x2e7de9]);
    }

    #[test]
    fn is_dark_matches_every_palette_and_system_appearance() {
        let cases = [
            ("system", WindowAppearance::Light, false),
            ("system", WindowAppearance::VibrantLight, false),
            ("system", WindowAppearance::Dark, true),
            ("system", WindowAppearance::VibrantDark, true),
            ("light", WindowAppearance::Dark, false),
            ("dark", WindowAppearance::Light, true),
            ("latte", WindowAppearance::Dark, false),
            ("frappe", WindowAppearance::Light, true),
            ("macchiato", WindowAppearance::Light, true),
            ("mocha", WindowAppearance::Light, true),
            ("tokyo-night", WindowAppearance::Light, true),
            ("tokyo-storm", WindowAppearance::Light, true),
            ("tokyo-day", WindowAppearance::Dark, false),
        ];

        for (id, appearance, expected_dark) in cases {
            let theme = Theme::for_name(id, appearance);
            assert_eq!(
                theme.is_dark(),
                expected_dark,
                "{id} ({appearance:?}) is_dark()"
            );
            assert_eq!(
                theme.dark, expected_dark,
                "{id} ({appearance:?}) dark field"
            );
            assert_eq!(
                theme.with_glass_native(true, true).is_dark(),
                expected_dark,
                "{id} native glass preserves is_dark()"
            );
        }
    }

    #[test]
    fn glass_works_with_every_palette_for_native_and_blurred_modes_with_transparent_sidebar() {
        let cases = [
            ("system", WindowAppearance::Light, false),
            ("system", WindowAppearance::VibrantLight, false),
            ("system", WindowAppearance::Dark, true),
            ("system", WindowAppearance::VibrantDark, true),
            ("light", WindowAppearance::Dark, false),
            ("dark", WindowAppearance::Light, true),
            ("latte", WindowAppearance::Dark, false),
            ("frappe", WindowAppearance::Light, true),
            ("macchiato", WindowAppearance::Light, true),
            ("mocha", WindowAppearance::Light, true),
            ("tokyo-night", WindowAppearance::Light, true),
            ("tokyo-storm", WindowAppearance::Light, true),
            ("tokyo-day", WindowAppearance::Dark, false),
        ];

        for (id, appearance, expected_dark) in cases {
            let base = Theme::for_name(id, appearance);
            assert_eq!(base.is_dark(), expected_dark, "{id} ({appearance:?}) dark");
            assert!(!base.glass, "{id} base must start opaque");

            for native in [false, true] {
                let glass = if native {
                    base.with_glass_native(true, true)
                } else {
                    base.with_glass(true)
                };
                assert!(glass.glass, "{id} (native={native}) glass flag");
                assert_eq!(hex(glass.bg), hex(base.bg), "{id} bg rgb");
                assert_eq!(hex(glass.surface), hex(base.surface), "{id} surface rgb");
                assert_eq!(
                    hex(glass.frame_bg),
                    hex(base.sidebar_bg),
                    "{id} frame_bg derives from palette sidebar_bg"
                );

                // Document & dialog surfaces stay fully opaque.
                assert_eq!(glass.bg.a, 1.0, "{id} bg opaque");
                assert_eq!(glass.surface.a, 1.0, "{id} surface opaque");
                assert_eq!(glass.sidebar_bg.a, 1.0, "{id} sidebar_bg opaque");
                assert_eq!(glass.fg.a, 1.0, "{id} fg opaque");
                assert_eq!(glass.muted.a, 1.0, "{id} muted opaque");
                assert_eq!(
                    glass.hover.a, 1.0,
                    "{id} opaque hover preserved for dialogs"
                );

                // Frame alpha follows native vs. non-native light/dark constants.
                let expected_frame_a = match (native, expected_dark) {
                    (true, true) => GLASS_NATIVE_FRAME_ALPHA_DARK,
                    (true, false) => GLASS_NATIVE_FRAME_ALPHA_LIGHT,
                    (false, true) => GLASS_FRAME_ALPHA_DARK,
                    (false, false) => GLASS_FRAME_ALPHA_LIGHT,
                };
                assert!(
                    (glass.frame_bg.a - expected_frame_a).abs() < 1e-6,
                    "{id} (native={native}) frame_bg alpha {}, expected {expected_frame_a}",
                    glass.frame_bg.a
                );

                // Sidebar panel is completely transparent (alpha 0) so the sidebar
                // shares the exact same glass as the rest of the chrome.
                assert_eq!(
                    glass.sidebar_panel_bg.a, 0.0,
                    "{id} (native={native}) sidebar_panel_bg must be fully transparent"
                );

                // Sidebar row hover & selected use translucent fg washes over glass.
                assert_eq!(hex(glass.sidebar_hover), hex(base.fg));
                assert_eq!(hex(glass.sidebar_selected), hex(base.fg));
                assert!(
                    (glass.sidebar_hover.a - GLASS_SIDEBAR_HOVER_ALPHA).abs() < 1e-6,
                    "{id} sidebar_hover alpha"
                );
                assert!(
                    (glass.sidebar_selected.a - GLASS_SIDEBAR_SELECTED_ALPHA).abs() < 1e-6,
                    "{id} sidebar_selected alpha"
                );

                // Turning glass off or degrading on X11/fullscreen restores opaque chrome cleanly.
                for opaque in [
                    glass.with_glass(false),
                    glass.with_glass_native(false, true),
                    glass.into_opaque_chrome(),
                ] {
                    assert!(!opaque.glass);
                    assert_eq!(opaque.frame_bg.a, 1.0);
                    assert_eq!(opaque.sidebar_panel_bg.a, 1.0);
                    assert_eq!(hex(opaque.frame_bg), hex(base.sidebar_bg));
                    assert_eq!(hex(opaque.sidebar_panel_bg), hex(base.bg));
                    assert_eq!(opaque.sidebar_hover, base.hover);
                    assert_eq!(opaque.sidebar_selected, base.hover);
                }
            }
        }
    }

    #[test]
    fn base_themes_keep_fully_opaque_chrome_and_document_colours() {
        for option in THEMES.iter() {
            for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
                let theme = Theme::for_name(option.id, appearance);
                assert!(!theme.glass, "{} must default opaque", option.id);
                assert_eq!(theme.bg.a, 1.0, "{} bg", option.id);
                assert_eq!(theme.surface.a, 1.0, "{} surface", option.id);
                assert_eq!(theme.sidebar_bg.a, 1.0, "{} sidebar_bg", option.id);
                assert_eq!(
                    theme.frame_bg, theme.sidebar_bg,
                    "{} frame_bg == sidebar_bg",
                    option.id
                );
                assert_eq!(
                    theme.sidebar_panel_bg, theme.bg,
                    "{} sidebar_panel_bg == bg",
                    option.id
                );
                assert_eq!(
                    theme.sidebar_hover, theme.hover,
                    "{} sidebar_hover == hover",
                    option.id
                );
                assert_eq!(
                    theme.sidebar_selected, theme.hover,
                    "{} sidebar_selected == hover",
                    option.id
                );
            }
        }
    }

    #[test]
    fn frame_opacity_overrides_the_wash_alpha_only_in_glass_mode() {
        for t in THEMES {
            let base = Theme::for_name(t.id, WindowAppearance::Light);
            let glass = base.with_glass_native(true, false);
            let faint = glass.with_frame_opacity(0.4);
            assert!((faint.frame_bg.a - 0.4).abs() < 1e-6, "{}", t.id);
            assert_eq!(hex(faint.frame_bg), hex(glass.frame_bg), "rgb unchanged");
            // Out-of-range values are clamped, never fully transparent.
            assert_eq!(glass.with_frame_opacity(0.0).frame_bg.a, GLASS_OPACITY_MIN);
            assert_eq!(glass.with_frame_opacity(9.0).frame_bg.a, GLASS_OPACITY_MAX);
            // Opaque chrome is left alone.
            assert_eq!(base.with_frame_opacity(0.4).frame_bg.a, base.frame_bg.a);
        }
        assert_eq!(clamp_glass_opacity(f32::NAN), GLASS_OPACITY_DEFAULT);
        assert_eq!(clamp_glass_opacity(0.1), GLASS_OPACITY_MIN);
    }
}
