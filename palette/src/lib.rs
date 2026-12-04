//! The shared colour palette of the oriel desktop environment.
//!
//! Kept free of graphics, Wayland, and async dependencies so that `oriel-ui`,
//! `oriel-desk`, `oriel-im`, `xdg-desktop-portal-oriel`, and standalone apps
//! (such as `oriel-shelter-ui`) all read the same cool grey-blue tokens and
//! resolve `oriel.desk` (`mode`, `accent`) in the same way.

/// An opaque sRGB colour: red, green, blue (0..=255).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    pub const BLACK: Rgb = Rgb([0, 0, 0]);
    pub const WHITE: Rgb = Rgb([255, 255, 255]);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self([r, g, b])
    }

    /// `0xRRGGBB`.
    pub const fn hex(value: u32) -> Self {
        Self([
            ((value >> 16) & 0xff) as u8,
            ((value >> 8) & 0xff) as u8,
            (value & 0xff) as u8,
        ])
    }

    /// Parses `"#rrggbb"` (case-insensitive, surrounding whitespace ignored).
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#')?;
        if hex.len() != 6 || !hex.is_ascii() {
            return None;
        }
        let value = u32::from_str_radix(hex, 16).ok()?;
        Some(Self::hex(value))
    }

    /// Formats as `"#rrggbb"` in lower-case hex.
    pub fn to_hex(self) -> String {
        let [r, g, b] = self.0;
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    /// Channels normalised to `0.0..=1.0` as `f32`.
    pub const fn to_f32(self) -> [f32; 3] {
        [
            self.0[0] as f32 / 255.0,
            self.0[1] as f32 / 255.0,
            self.0[2] as f32 / 255.0,
        ]
    }

    /// Channels normalised to `0.0..=1.0` as `f64` (for the portal's `(ddd)`).
    pub const fn to_f64(self) -> [f64; 3] {
        [
            self.0[0] as f64 / 255.0,
            self.0[1] as f64 / 255.0,
            self.0[2] as f64 / 255.0,
        ]
    }

    /// Straight sRGB interpolation `t` (0..=1) of the way toward `other`.
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let m = |a: u8, b: u8| -> u8 {
            let v = f32::from(a) + (f32::from(b) - f32::from(a)) * t;
            v.round().clamp(0.0, 255.0) as u8
        };
        Self([
            m(self.0[0], other.0[0]),
            m(self.0[1], other.0[1]),
            m(self.0[2], other.0[2]),
        ])
    }

    /// WCAG 2.x relative luminance in `0.0..=1.0`.
    pub fn relative_luminance(self) -> f32 {
        fn linear(channel: u8) -> f32 {
            let c = f32::from(channel) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(self.0[0]) + 0.7152 * linear(self.0[1]) + 0.0722 * linear(self.0[2])
    }
}

/// An accent colour preset, known by its `id`, with tuned light/dark accent and link values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentPreset {
    pub id: &'static str,
    pub light: Rgb,
    pub dark: Rgb,
    pub light_link: Rgb,
    pub dark_link: Rgb,
}

impl AccentPreset {
    pub const fn accent(self, dark: bool) -> Rgb {
        if dark { self.dark } else { self.light }
    }

    pub const fn link(self, dark: bool) -> Rgb {
        if dark { self.dark_link } else { self.light_link }
    }
}

/// Curated accent presets tuned for the cool grey-blue base palette.
pub const ACCENTS: &[AccentPreset] = &[
    AccentPreset {
        id: "blue",
        light: Rgb::hex(0x3b6fd6),
        dark: Rgb::hex(0x4d7ad9),
        light_link: Rgb::hex(0x1f5fd0),
        dark_link: Rgb::hex(0x7ab8ff),
    },
    AccentPreset {
        id: "teal",
        light: Rgb::hex(0x247a73),
        dark: Rgb::hex(0x47a89f),
        light_link: Rgb::hex(0x1b6862),
        dark_link: Rgb::hex(0x6fd0c7),
    },
    AccentPreset {
        id: "green",
        light: Rgb::hex(0x2f7d4b),
        dark: Rgb::hex(0x4fa86f),
        light_link: Rgb::hex(0x236b3d),
        dark_link: Rgb::hex(0x77cc95),
    },
    AccentPreset {
        id: "amber",
        light: Rgb::hex(0xb87614),
        dark: Rgb::hex(0xdba03b),
        light_link: Rgb::hex(0x995f0a),
        dark_link: Rgb::hex(0xf0be65),
    },
    AccentPreset {
        id: "orange",
        light: Rgb::hex(0xc85a26),
        dark: Rgb::hex(0xe37846),
        light_link: Rgb::hex(0xad4617),
        dark_link: Rgb::hex(0xf59b70),
    },
    AccentPreset {
        id: "red",
        light: Rgb::hex(0xc94440),
        dark: Rgb::hex(0xe0605a),
        light_link: Rgb::hex(0xb03330),
        dark_link: Rgb::hex(0xf28883),
    },
    AccentPreset {
        id: "pink",
        light: Rgb::hex(0xbd457a),
        dark: Rgb::hex(0xdc689c),
        light_link: Rgb::hex(0xa33365),
        dark_link: Rgb::hex(0xf08fb9),
    },
    AccentPreset {
        id: "purple",
        light: Rgb::hex(0x6d52c7),
        dark: Rgb::hex(0x8c72e0),
        light_link: Rgb::hex(0x593eb3),
        dark_link: Rgb::hex(0xb09cf2),
    },
    AccentPreset {
        id: "slate",
        light: Rgb::hex(0x526075),
        dark: Rgb::hex(0x7c8da6),
        light_link: Rgb::hex(0x3d4a5e),
        dark_link: Rgb::hex(0xa3b4cc),
    },
];

/// Finds a curated accent preset by its `id` (case-insensitive).
pub fn accent_preset(id: &str) -> Option<&'static AccentPreset> {
    let id = id.trim();
    ACCENTS.iter().find(|p| p.id.eq_ignore_ascii_case(id))
}

/// The default wallpaper gradient shown when no picture is set.
pub const WALLPAPER_GRADIENT: (Rgb, Rgb) = (Rgb::hex(0x3a5f8f), Rgb::hex(0x1b2433));

/// Semantic colours for the whole desktop (cool grey-blue base).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    /// Window / backdrop base colour.
    pub background: Rgb,
    /// Primary surface: cards, menus, panels, fields.
    pub surface: Rgb,
    pub text: Rgb,
    /// Secondary text: descriptions, labels.
    pub text_dim: Rgb,
    /// Tertiary text: hints, disabled captions.
    pub text_faint: Rgb,
    /// Active, selected, or primary action colour.
    pub accent: Rgb,
    /// Legible ink drawn on top of `accent`.
    pub accent_text: Rgb,
    /// Pressable link text.
    pub link: Rgb,
    /// Destructive action or error colour.
    pub danger: Rgb,
    /// Warning colour.
    pub warning: Rgb,
    /// Focused window decoration title bar & border.
    pub frame: Rgb,
    /// Unfocused window decoration title bar & border.
    pub frame_inactive: Rgb,
}

impl Palette {
    /// Cool grey-blue dark palette.
    pub const fn dark() -> Self {
        Self {
            dark: true,
            background: Rgb::hex(0x293342),
            surface: Rgb::hex(0x1e2026),
            text: Rgb::hex(0xeeeeee),
            text_dim: Rgb::hex(0xc8ccd6),
            text_faint: Rgb::hex(0x9aa0ad),
            accent: Rgb::hex(0x4d7ad9),
            accent_text: Rgb::WHITE,
            link: Rgb::hex(0x7ab8ff),
            danger: Rgb::hex(0xe0605a),
            warning: Rgb::hex(0xf0c040),
            frame: Rgb::hex(0x2b303b),
            frame_inactive: Rgb::hex(0x23262e),
        }
    }

    /// Cool grey-blue light palette.
    pub const fn light() -> Self {
        Self {
            dark: false,
            background: Rgb::hex(0xc9d1dc),
            surface: Rgb::hex(0xf4f5f7),
            text: Rgb::hex(0x1d2026),
            text_dim: Rgb::hex(0x4a505c),
            text_faint: Rgb::hex(0x767d8c),
            accent: Rgb::hex(0x3b6fd6),
            accent_text: Rgb::WHITE,
            link: Rgb::hex(0x1f5fd0),
            danger: Rgb::hex(0xd64540),
            warning: Rgb::hex(0xb88200),
            frame: Rgb::hex(0xe5e8ee),
            frame_inactive: Rgb::hex(0xf0f2f5),
        }
    }

    /// Resolves `mode` (`"dark"` -> dark; anything else -> light) and optional
    /// `accent` (a preset id like `"teal"` or a `"#rrggbb"` hex string) as kept
    /// in `oriel.desk`.
    pub fn from_desk(mode: Option<&str>, accent: Option<&str>) -> Self {
        let base = match mode {
            Some("dark") => Self::dark(),
            _ => Self::light(),
        };
        let Some(accent) = accent.map(str::trim).filter(|s| !s.is_empty()) else {
            return base;
        };
        if let Some(preset) = accent_preset(accent) {
            return base.with_preset(*preset);
        }
        if let Some(rgb) = Rgb::parse(accent) {
            return base.with_accent(rgb);
        }
        base
    }

    /// Applies a curated preset, keeping its hand-tuned link colour and
    /// legible `accent_text`.
    pub fn with_preset(mut self, preset: AccentPreset) -> Self {
        let accent = preset.accent(self.dark);
        self.accent = accent;
        self.accent_text = contrast_text(accent);
        self.link = preset.link(self.dark);
        self
    }

    /// Applies an arbitrary accent colour, deriving `accent_text` and `link`.
    pub fn with_accent(mut self, accent: Rgb) -> Self {
        self.accent = accent;
        self.accent_text = contrast_text(accent);
        self.link = if self.dark {
            accent.mix(Rgb::WHITE, 0.28)
        } else {
            accent.mix(Rgb::BLACK, 0.16)
        };
        self
    }
}

/// Chooses dark or white text for best contrast on top of `bg`.
pub fn contrast_text(bg: Rgb) -> Rgb {
    if bg.relative_luminance() > 0.45 {
        Rgb::hex(0x1d2026)
    } else {
        Rgb::WHITE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_parse_and_hex_roundtrip() {
        let blue = Rgb::parse("#4d7ad9").unwrap();
        assert_eq!(blue, Rgb::hex(0x4d7ad9));
        assert_eq!(blue.to_hex(), "#4d7ad9");
        assert_eq!(Rgb::parse(" #3B6FD6 "), Some(Rgb::hex(0x3b6fd6)));
        assert_eq!(Rgb::parse("3b6fd6"), None);
        assert_eq!(Rgb::parse("#12345"), None);
        assert_eq!(Rgb::parse("#gggggg"), None);
    }

    #[test]
    fn from_desk_defaults_and_presets() {
        assert_eq!(Palette::from_desk(None, None), Palette::light());
        assert_eq!(Palette::from_desk(Some("dark"), None), Palette::dark());
        assert_eq!(
            Palette::from_desk(Some("light"), Some("blue")),
            Palette::light()
        );
        assert_eq!(
            Palette::from_desk(Some("dark"), Some("blue")),
            Palette::dark()
        );

        let teal = Palette::from_desk(Some("dark"), Some("teal"));
        assert!(teal.dark);
        assert_eq!(teal.accent, Rgb::hex(0x47a89f));
        assert_eq!(teal.link, Rgb::hex(0x6fd0c7));

        let custom = Palette::from_desk(Some("light"), Some("#ffdd55"));
        assert_eq!(custom.accent, Rgb::hex(0xffdd55));
        assert_eq!(
            custom.accent_text,
            Rgb::hex(0x1d2026),
            "bright yellow accent gets dark text"
        );

        // Unknown values fall back to default blue cleanly.
        assert_eq!(
            Palette::from_desk(Some("dark"), Some("not-a-color")),
            Palette::dark()
        );
    }

    #[test]
    fn rgb_mix_endpoints_and_midpoint() {
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 0.0), Rgb::BLACK);
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 1.0), Rgb::WHITE);
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 0.5), Rgb::new(128, 128, 128));
    }
}
