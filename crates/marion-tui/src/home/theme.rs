//! The home screen's palette and glyphs: one accent, the terminal's own ANSI-16 colours for
//! status, and `DIM` for everything that is context rather than content.
//!
//! # Why the status colours are ANSI-16 and the accent is not
//!
//! An ANSI-16 colour is remapped by the terminal's theme — that is what makes one byte stream read
//! on a dark and a light background alike — so every **status** colour is one of them, and every
//! status is also a glyph (see [`crate::tree::Tone`] and [`Ready`]): an operator on a monochrome
//! terminal, or one who cannot tell red from green, reads the glyph.
//!
//! The accent is the exception, because it marks *where you are* (the selected row, the active
//! tab, the prompt caret) rather than *what state something is in*, and no ANSI-16 colour is free
//! for that. It is `rgb(193,95,60)`, chosen for about 4:1 contrast against both `#ffffff` and
//! `#0d1117`, because a truecolour value is **not** remapped and must survive either background by
//! itself. A terminal that does not advertise truecolour gets `Indexed(173)`, the nearest entry of
//! the 256-colour cube.

use ratatui::style::{Color, Modifier, Style};

/// The accent, where the terminal takes 24-bit colour.
pub const ACCENT_RGB: Color = Color::Rgb(193, 95, 60);
/// The accent's nearest 256-colour cube entry, for terminals that do not advertise truecolour.
pub const ACCENT_256: Color = Color::Indexed(173);
/// The grey that says "marion has not measured this": an unknown state, an absent capability. One
/// explicit mid grey and no `DIM`, the darkest that clears 4.5:1 against `#1e1e1e` (see
/// [`crate::tree::greyed`]).
pub const GREY_RGB: Color = Color::Rgb(0x8a, 0x8a, 0x8a);
/// The same grey on the 256-colour grey ramp: entry 245 is exactly `#8a8a8a`.
pub const GREY_256: Color = Color::Indexed(245);

/// Which accent the terminal can show, and whether to show colour at all. Everything else in the
/// palette is the same either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub truecolor: bool,
    /// `NO_COLOR` is set (<https://no-color.org>): no colour anywhere, only weight and glyphs, which
    /// already carry every status on their own.
    pub mono: bool,
}

impl Theme {
    /// The truecolour theme, which the snapshots and PNG renders use.
    pub const TRUECOLOR: Theme = Theme {
        truecolor: true,
        mono: false,
    };
    /// The 256-colour fallback.
    pub const INDEXED: Theme = Theme {
        truecolor: false,
        mono: false,
    };

    /// Read `COLORTERM` the way terminals advertise 24-bit colour (`truecolor` or `24bit`), and
    /// `NO_COLOR` the way <https://no-color.org> says: set and not empty means no colour.
    pub fn from_env() -> Theme {
        Theme {
            mono: std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
            ..Theme::from_colorterm(std::env::var("COLORTERM").ok().as_deref())
        }
    }

    /// [`Theme::from_env`] without the environment, for tests.
    pub fn from_colorterm(value: Option<&str>) -> Theme {
        let truecolor = matches!(
            value.map(str::to_ascii_lowercase).as_deref(),
            Some("truecolor" | "24bit")
        );
        Theme {
            truecolor,
            mono: false,
        }
    }

    /// Strip every colour from `area` of `buf` where the theme is [`Theme::mono`], keeping weight,
    /// dimness and every glyph: what a screen drawn with colour becomes under `NO_COLOR`.
    pub fn decolour(self, area: ratatui::layout::Rect, buf: &mut ratatui::buffer::Buffer) {
        if !self.mono {
            return;
        }
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                let cell = &mut buf[(x, y)];
                cell.set_fg(Color::Reset);
                cell.set_bg(Color::Reset);
            }
        }
    }

    pub fn accent_color(self) -> Color {
        if self.truecolor {
            ACCENT_RGB
        } else {
            ACCENT_256
        }
    }

    /// The unmeasured grey, as this terminal can show it.
    pub fn grey(self) -> Color {
        if self.truecolor { GREY_RGB } else { GREY_256 }
    }

    /// The accent foreground: where you are.
    pub fn accent(self) -> Style {
        Style::default().fg(self.accent_color())
    }

    /// The accent, bold: the caret, the active tab, a key that acts on the selection.
    pub fn key(self) -> Style {
        self.accent().add_modifier(Modifier::BOLD)
    }
}

/// Context rather than content: labels, units, separators, anything the eye should skip.
pub fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

/// The one thing on a row an operator is looking for.
pub fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

/// Section headers and expansion labels: dim bold capitals, which is how small caps read at
/// terminal size. (Unicode small capitals are missing from most terminal fonts and would render in
/// a fallback face.)
pub fn label() -> Style {
    dim().add_modifier(Modifier::BOLD)
}

/// Text that says the operator is needed: a sign-in, a permission, a question.
pub fn warn() -> Style {
    Style::default().fg(Color::Yellow)
}

/// Text that says something failed.
pub fn bad() -> Style {
    Style::default().fg(Color::Red)
}

/// Text that says something went well (lines added, a passing check).
pub fn good() -> Style {
    Style::default().fg(Color::Green)
}

/// A harness's readiness, from `marion doctor`'s answer: the glyph is the fact, the colour repeats
/// it where there is colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ready {
    /// Installed, admitted, signed in.
    Ready,
    /// Usable once the operator does something: sign in, answer a prompt.
    Attention,
    /// Installed but unusable as it stands: too old, too new, a failed probe.
    Broken,
    /// Not installed.
    Absent,
    /// The check has not answered yet.
    Checking,
}

impl Ready {
    /// One column, distinct per kind, and still: nothing on the home screen animates, so a screen
    /// waiting on a probe keeps no clock.
    pub fn glyph(self) -> &'static str {
        match self {
            Ready::Ready => "●",
            Ready::Attention => "◐",
            Ready::Broken => "✗",
            Ready::Absent => "○",
            Ready::Checking => "◌",
        }
    }

    pub fn style(self, theme: Theme) -> Style {
        match self {
            Ready::Ready => Style::default().fg(Color::Green),
            Ready::Attention => warn(),
            Ready::Broken => bad(),
            Ready::Absent => dim(),
            Ready::Checking => theme.accent(),
        }
    }

    /// The style of the note beside the glyph: only the kinds that need the operator are coloured,
    /// so the eye lands on them.
    pub fn note_style(self) -> Style {
        match self {
            Ready::Attention => warn(),
            Ready::Broken => bad(),
            _ => dim(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truecolour_is_read_from_colorterm_and_nothing_else() {
        assert!(Theme::from_colorterm(Some("truecolor")).truecolor);
        assert!(Theme::from_colorterm(Some("24bit")).truecolor);
        assert!(Theme::from_colorterm(Some("TrueColor")).truecolor);
        assert!(!Theme::from_colorterm(Some("256color")).truecolor);
        assert!(!Theme::from_colorterm(None).truecolor);
        assert_eq!(Theme::TRUECOLOR.accent_color(), ACCENT_RGB);
        assert_eq!(Theme::INDEXED.accent_color(), ACCENT_256);
        assert_eq!(Theme::TRUECOLOR.grey(), GREY_RGB);
        assert_eq!(Theme::INDEXED.grey(), GREY_256);
    }

    /// The grey's 256-colour entry is the same grey, not merely a near one: the ramp's entry
    /// `232 + n` is `8 + 10n` on each channel.
    #[test]
    fn the_greys_fallback_is_the_same_grey_on_the_ramp() {
        let (Color::Rgb(r, g, b), Color::Indexed(i)) = (GREY_RGB, GREY_256) else {
            panic!("{GREY_RGB:?} {GREY_256:?}")
        };
        let level = 8 + 10 * (u16::from(i) - 232);
        assert_eq!(
            (u16::from(r), u16::from(g), u16::from(b)),
            (level, level, level)
        );
    }

    /// Every readiness kind is told apart by its glyph alone, and every status colour is one the
    /// terminal theme remaps.
    #[test]
    fn readiness_glyphs_are_distinct_and_colours_are_ansi_16() {
        let kinds = [Ready::Ready, Ready::Attention, Ready::Broken, Ready::Absent];
        let mut glyphs: std::collections::BTreeSet<_> = kinds.iter().map(|k| k.glyph()).collect();
        assert_eq!(glyphs.len(), kinds.len());
        assert!(
            glyphs.insert(Ready::Checking.glyph()),
            "checking has a glyph of its own"
        );
        for k in kinds {
            assert!(
                !matches!(
                    k.style(Theme::TRUECOLOR).fg,
                    Some(Color::Rgb(..) | Color::Indexed(_))
                ),
                "{k:?} is not an ANSI-16 colour"
            );
        }
    }

    /// The accent's truecolour value clears 3:1 against both a white and a near-black ground.
    #[test]
    fn the_accent_reads_on_dark_and_light_grounds() {
        fn lum(c: (u8, u8, u8)) -> f64 {
            let ch = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c.0) + 0.7152 * ch(c.1) + 0.0722 * ch(c.2)
        }
        let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
        let accent = lum((193, 95, 60));
        assert!(ratio(accent, lum((255, 255, 255))) >= 3.0);
        assert!(ratio(accent, lum((0x0d, 0x11, 0x17))) >= 3.0);
    }
}
