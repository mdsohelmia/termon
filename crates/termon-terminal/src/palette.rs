/// An sRGB color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// `#rrggbb`. Anything else is `None`.
    pub fn parse(hex: &str) -> Option<Self> {
        let hex = hex.trim().strip_prefix('#')?;
        if hex.len() < 6 || !hex.is_ascii() {
            return None;
        }
        let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Self::new(channel(0)?, channel(2)?, channel(4)?))
    }

    /// Two thirds of the brightness: the "dim" (SGR 2) variant.
    pub fn dim(self) -> Self {
        let f = |c: u8| (u16::from(c) * 2 / 3) as u8;
        Self::new(f(self.r), f(self.g), f(self.b))
    }

    /// Relative luminance (WCAG 2), 0 for black to 1 for white.
    pub fn luminance(self) -> f32 {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// WCAG contrast ratio with `other`, from 1 to 21.
    pub fn contrast(self, other: Rgb) -> f32 {
        let (a, b) = (self.luminance() + 0.05, other.luminance() + 0.05);
        a.max(b) / a.min(b)
    }

    /// `self` with `amount` (0–1) of `other` mixed in.
    pub fn mix(self, other: Rgb, amount: f32) -> Self {
        let amount = amount.clamp(0.0, 1.0);
        let f =
            |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
        Self::new(f(self.r, other.r), f(self.g, other.g), f(self.b, other.b))
    }
}

impl From<alacritty_terminal::vte::ansi::Rgb> for Rgb {
    fn from(c: alacritty_terminal::vte::ansi::Rgb) -> Self {
        Self::new(c.r, c.g, c.b)
    }
}

/// The colors a terminal draws with. Usually derived from the app theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the bright
    /// variants in the same order.
    pub ansi: [Rgb; 16],
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// Background of selected cells.
    pub selection: Rgb,
}

impl Default for Palette {
    /// xterm-like defaults on a dark background.
    fn default() -> Self {
        let hex = |s| Rgb::parse(s).unwrap_or(Rgb::new(0, 0, 0));
        Self {
            ansi: [
                hex("#1d1f21"),
                hex("#cc6666"),
                hex("#b5bd68"),
                hex("#f0c674"),
                hex("#81a2be"),
                hex("#b294bb"),
                hex("#8abeb7"),
                hex("#c5c8c6"),
                hex("#666666"),
                hex("#d54e53"),
                hex("#b9ca4a"),
                hex("#e7c547"),
                hex("#7aa6da"),
                hex("#c397d8"),
                hex("#70c0b1"),
                hex("#eaeaea"),
            ],
            foreground: hex("#c5c8c6"),
            background: hex("#1d1f21"),
            cursor: hex("#c5c8c6"),
            selection: hex("#373b41"),
        }
    }
}

impl Palette {
    /// One of the 256 indexed colors: the 16 ANSI colors, the 6×6×6 cube,
    /// then 24 grays (xterm's values).
    pub fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[usize::from(index)],
            16..=231 => {
                let i = index - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Rgb::new(level(i / 36), level((i / 6) % 6), level(i % 6))
            }
            _ => {
                let v = 8 + (index - 232) * 10;
                Rgb::new(v, v, v)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_colors_follow_xterm() {
        let palette = Palette::default();
        assert_eq!(palette.indexed(1), palette.ansi[1]);
        assert_eq!(palette.indexed(16), Rgb::new(0, 0, 0));
        assert_eq!(palette.indexed(196), Rgb::new(255, 0, 0));
        assert_eq!(palette.indexed(231), Rgb::new(255, 255, 255));
        assert_eq!(palette.indexed(232), Rgb::new(8, 8, 8));
        assert_eq!(palette.indexed(255), Rgb::new(238, 238, 238));
    }

    #[test]
    fn contrast_follows_wcag() {
        let (black, white) = (Rgb::new(0, 0, 0), Rgb::new(255, 255, 255));
        assert!((black.contrast(white) - 21.).abs() < 0.01);
        assert!((white.contrast(white) - 1.).abs() < 0.01);
    }

    #[test]
    fn hex_parsing_is_strict() {
        assert_eq!(Rgb::parse("#ff8000"), Some(Rgb::new(255, 128, 0)));
        assert_eq!(Rgb::parse("#ff8000cc"), Some(Rgb::new(255, 128, 0)));
        assert_eq!(Rgb::parse("ff8000"), None);
        assert_eq!(Rgb::parse("#ff80"), None);
    }
}
