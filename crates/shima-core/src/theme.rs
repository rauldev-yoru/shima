//! Host design tokens (dark only). Plugins pick semantic tones; colours live here.

use crate::view::{Gap, TextStyle, Tone};

/// WCAG AA for normal text.
pub const MIN_CONTRAST: f32 = 4.5;

/// Straight (non-premultiplied) sRGB colour, 0..=1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn hex(v: u32) -> Self {
        Self { r: ((v >> 16) & 0xff) as f32 / 255.0, g: ((v >> 8) & 0xff) as f32 / 255.0, b: (v & 0xff) as f32 / 255.0, a: 1.0 }
    }

    pub fn alpha(self, a: f32) -> Self {
        Self { a: self.a * a, ..self }
    }

    /// `self` composited over `bg`.
    pub fn over(self, bg: Rgba) -> Rgba {
        let a = self.a + bg.a * (1.0 - self.a);
        if a <= 0.0 {
            return Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        }
        let mix = |f: f32, b: f32| (f * self.a + b * bg.a * (1.0 - self.a)) / a;
        Rgba { r: mix(self.r, bg.r), g: mix(self.g, bg.g), b: mix(self.b, bg.b), a }
    }

    fn luminance(self) -> f32 {
        let lin = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }
}

/// WCAG contrast ratio of `fg` (composited over `bg`) against `bg`.
pub fn contrast(fg: Rgba, bg: Rgba) -> f32 {
    let (a, b) = (fg.over(bg).luminance(), bg.luminance());
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub bg: Rgba,
    pub rim: Rgba,
    pub text: Rgba,
    pub secondary: Rgba,
    pub tertiary: Rgba,
    pub ok: Rgba,
    pub info: Rgba,
    pub warn: Rgba,
    pub crit: Rgba,
    pub accent: Rgba,
    /// Raised surfaces of the settings window (dialogs, popups) and its text inputs.
    pub surface: Rgba,
    pub field: Rgba,
    /// Buttons and other controls: at rest, hovered, pressed.
    pub control: Rgba,
    pub control_hover: Rgba,
    pub control_active: Rgba,
    /// Behind a modal dialog: dark enough that the page under it can't be mistaken for part of it.
    pub scrim: Rgba,
    /// Under a hovered row or tab of the island.
    pub hover: Rgba,
    /// Width of the island's outline (2 in high contrast).
    pub rim_w: f32,
    /// Windows high contrast: system colours, solid fills only, outlined controls.
    pub hc: bool,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            bg: Rgba::hex(0x0E0E11),
            rim: Rgba::hex(0xFFFFFF).alpha(0.09),
            text: Rgba::hex(0xF5F5F7),
            secondary: Rgba::hex(0x9E9EA8),
            tertiary: Rgba::hex(0x80808A),
            ok: Rgba::hex(0x30D158),
            info: Rgba::hex(0x64D2FF),
            warn: Rgba::hex(0xFFD60A),
            crit: Rgba::hex(0xFF6B61),
            accent: Rgba::hex(0x60CDFF),
            surface: Rgba::hex(0x17171C),
            field: Rgba::hex(0x1E1E24),
            control: Rgba::hex(0x26262C),
            control_hover: Rgba::hex(0x303036),
            control_active: Rgba::hex(0x3A3A40),
            scrim: Rgba::hex(0x000000).alpha(0.75),
            hover: Rgba::hex(0xFFFFFF).alpha(0.04).over(Rgba::hex(0x0E0E11)),
            rim_w: 1.0,
            hc: false,
        }
    }

    /// Windows high contrast (`SPI_GETHIGHCONTRAST`) from the system colours `COLOR_WINDOW`,
    /// `COLOR_WINDOWTEXT` and `COLOR_HIGHLIGHT`: one text colour for every tone (semantic tints
    /// would be the low-contrast colours the user turned off), the highlight as accent, solid fills.
    pub fn high_contrast(window: Rgba, text: Rgba, highlight: Rgba) -> Self {
        Self {
            bg: window,
            rim: text,
            text,
            secondary: text,
            tertiary: text,
            ok: text,
            info: text,
            warn: text,
            crit: text,
            accent: highlight,
            hover: window,
            rim_w: 2.0,
            hc: true,
            ..Self::dark()
        }
    }

    /// Use the system accent, lightened until it reads on the island background.
    pub fn with_accent(mut self, accent: Rgba) -> Self {
        let mut c = Rgba { a: 1.0, ..accent };
        while contrast(c, self.bg) < MIN_CONTRAST {
            c = Rgba::hex(0xFFFFFF).alpha(0.12).over(c);
        }
        self.accent = c;
        self
    }

    pub fn tone(&self, t: Tone) -> Rgba {
        match t {
            Tone::Neutral => self.text,
            Tone::Secondary => self.secondary,
            Tone::Tertiary => self.tertiary,
            Tone::Ok => self.ok,
            Tone::Info => self.info,
            Tone::Warn => self.warn,
            Tone::Crit => self.crit,
            Tone::Accent => self.accent,
        }
    }

    fn is_gray(t: Tone) -> bool {
        matches!(t, Tone::Neutral | Tone::Secondary | Tone::Tertiary)
    }

    /// Opaque tinted fill (badges, tracks) for a tone; the background in high contrast (the
    /// layout outlines those controls instead).
    pub fn fill(&self, t: Tone) -> Rgba {
        if self.hc {
            return self.bg;
        }
        let tint = if Self::is_gray(t) { self.text.alpha(0.10) } else { self.tone(t).alpha(0.18) };
        tint.over(self.bg)
    }

    /// Text colour on [`Theme::fill`].
    pub fn on_fill(&self, t: Tone) -> Rgba {
        match t {
            _ if self.hc => self.text,
            Tone::Neutral => self.text,
            Tone::Secondary | Tone::Tertiary => self.secondary,
            _ => self.tone(t),
        }
    }
}

pub fn font_size(s: TextStyle) -> f32 {
    match s {
        TextStyle::Caption => 11.0,
        TextStyle::Footnote => 12.0,
        TextStyle::Body => 13.0,
        TextStyle::Headline => 15.0,
        TextStyle::Title => 18.0,
        TextStyle::Display => 26.0,
    }
}

pub fn gap(g: Gap) -> f32 {
    match g {
        Gap::Xs => 4.0,
        Gap::S => 8.0,
        Gap::M => 12.0,
        Gap::L => 16.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TONES: [Tone; 8] = [Tone::Neutral, Tone::Secondary, Tone::Tertiary, Tone::Ok, Tone::Info, Tone::Warn, Tone::Crit, Tone::Accent];

    #[test]
    fn every_tone_reads_on_background_and_on_its_fill() {
        let t = Theme::dark();
        for tone in TONES {
            assert!(contrast(t.tone(tone), t.bg) >= MIN_CONTRAST, "{tone:?} on bg");
            assert!(contrast(t.on_fill(tone), t.fill(tone)) >= MIN_CONTRAST, "{tone:?} on fill");
        }
        // Dark text on solid tone fills (primary/danger buttons); every tone on a hovered row.
        assert!(contrast(t.bg, t.accent) >= MIN_CONTRAST);
        assert!(TONES.iter().all(|&tone| contrast(t.tone(tone), t.hover) >= MIN_CONTRAST));
        assert!(contrast(t.bg, t.crit) >= MIN_CONTRAST);
    }

    #[test]
    fn high_contrast_palettes_read_everywhere() {
        // Windows' "High Contrast Black" / "White": window, window text, highlight.
        for (w, x, h) in [(0x000000, 0xFFFFFF, 0x1AEBFF), (0xFFFFFF, 0x000000, 0x37006E)] {
            let t = Theme::high_contrast(Rgba::hex(w), Rgba::hex(x), Rgba::hex(h));
            for tone in TONES {
                assert!(contrast(t.tone(tone), t.bg) >= MIN_CONTRAST && contrast(t.on_fill(tone), t.fill(tone)) >= MIN_CONTRAST, "{tone:?}");
            }
            assert!(contrast(t.bg, t.accent) >= MIN_CONTRAST, "text on a primary button");
        }
    }

    #[test]
    fn system_accent_is_lightened_until_readable() {
        let t = Theme::dark().with_accent(Rgba::hex(0x0078D4)); // Windows default blue
        assert!(contrast(t.accent, t.bg) >= MIN_CONTRAST);
        assert!(contrast(t.bg, t.accent) >= MIN_CONTRAST);
    }
}
