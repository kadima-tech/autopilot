//! The one place colours, sizes and radii come from.
//!
//! [`Theme::base`] is `autopilot_shared::theme::DARK`, the tokens a test
//! keeps in step with `theme.tokens.css`. The rest are the
//! hand-mixed state tints and component colours the stylesheet spells out
//! per rule (`.banner`, `.btn.danger`, `.markdown code`…). Components read
//! [`theme()`]; nothing outside this module writes a colour literal.

use autopilot_shared::present::Tone;
use autopilot_shared::theme::{self as tokens, PillColors, Tokens, DARK};
use gpui::{px, rgb, rgba, Pixels, Rgba};

pub use autopilot_shared::theme::{MONO_FONT, UI_FONT};

/// A semantic fill: background, border and text of a tinted surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tint {
    pub bg: u32,
    pub border: u32,
    pub fg: u32,
}

/// One button variant: resting fill, border and text, plus hover and pressed
/// fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonColors {
    pub bg: u32,
    pub border: u32,
    pub fg: u32,
    pub hover_bg: u32,
    pub pressed_bg: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeColors {
    pub block_fg: u32,
    pub inline_fg: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffColors {
    pub add_bg: u32,
    pub add_fg: u32,
    pub remove_bg: u32,
    pub remove_fg: u32,
    pub hunk_bg: u32,
}

/// `.stage-badge.<stage>` and `.stage-badge-dot.<stage>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageColors {
    pub fg: u32,
    pub dot: u32,
    pub border: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub base: Tokens,
    /// `.banner`, `.btn.danger`: error and destructive surfaces.
    pub error: Tint,
    /// `.count.attention`.
    pub attention_count: Tint,
    /// Amber count on a workstream row with open attention items.
    pub warning_count: Tint,
    /// An attention card (approval, question, failure) under a header.
    pub attention: Tint,
    /// The border of an urgent attention card.
    pub urgent_border: u32,
    pub button_plain: ButtonColors,
    pub button_primary: ButtonColors,
    pub button_danger: ButtonColors,
    /// A step that is safe to take now: merge a ready change.
    pub button_success: ButtonColors,
    /// A step that needs care first: fix conflicts, wait for CI.
    pub button_warning: ButtonColors,
    pub code: CodeColors,
    pub diff: DiffColors,
    /// `.project-stage-filter:hover` and `.project-card:hover` borders.
    pub hover_border: u32,
    /// `.overlay`: the backdrop behind a dialog, as RGBA (see [`translucent`]).
    pub backdrop: u32,
    /// `.chat-composer.drop-active`: the fill while images are dragged over, RGBA.
    pub drop_target: u32,
    /// `.image-preview-overlay`: the image viewer's darker backdrop, RGBA.
    pub image_backdrop: u32,
    /// `.image-preview-stage`: the well behind a full image.
    pub image_stage: u32,
}

pub const DARK_THEME: Theme = Theme {
    base: DARK,
    error: Tint {
        bg: 0x241314,
        border: 0x3d2220,
        fg: 0xffb3a6,
    },
    attention_count: Tint {
        bg: 0x3a1a18,
        border: 0x3a1a18,
        fg: 0xff8a72,
    },
    warning_count: Tint {
        bg: 0x3a2614,
        border: 0x3a2614,
        fg: DARK.amber,
    },
    attention: Tint {
        bg: 0x1f1a12,
        border: 0x4a3a22,
        fg: DARK.amber,
    },
    urgent_border: 0x5a2a20,
    button_plain: ButtonColors {
        bg: DARK.panel_2,
        border: DARK.line,
        fg: DARK.text,
        hover_bg: DARK.panel_3,
        pressed_bg: DARK.line,
    },
    button_primary: ButtonColors {
        bg: DARK.accent,
        border: DARK.accent,
        fg: DARK.bg,
        hover_bg: 0x96b1fa,
        pressed_bg: 0x678ceb,
    },
    button_danger: ButtonColors {
        bg: 0x241314,
        border: 0x4a2723,
        fg: 0xffb3a6,
        hover_bg: 0x2e1718,
        pressed_bg: 0x38191b,
    },
    button_success: ButtonColors {
        bg: DARK.green,
        border: DARK.green,
        fg: DARK.bg,
        hover_bg: 0x63cf9b,
        pressed_bg: 0x3caf78,
    },
    button_warning: ButtonColors {
        bg: 0x2a2112,
        border: 0x4d3b1c,
        fg: 0xf0c674,
        hover_bg: 0x332816,
        pressed_bg: 0x3d301a,
    },
    code: CodeColors {
        block_fg: 0xc9cdd4,
        inline_fg: 0xe6c07b,
    },
    diff: DiffColors {
        add_bg: 0x12261a,
        add_fg: 0xb8e6c0,
        remove_bg: 0x2a1517,
        remove_fg: 0xf2b8ae,
        hunk_bg: 0x141a26,
    },
    hover_border: 0x3b4560,
    backdrop: 0x070a109e,
    drop_target: 0x7c9ef80f,
    image_backdrop: 0x04060bd6,
    image_stage: 0x0b0e14,
};

/// The active theme. There is one (dark), as on the web.
pub fn theme() -> &'static Theme {
    &DARK_THEME
}

/// A theme colour as a GPUI fill.
pub fn color(hex: u32) -> Rgba {
    rgb(hex)
}

/// A colour with alpha, `0xRRGGBBAA`.
pub fn translucent(hex: u32) -> Rgba {
    rgba(hex)
}

impl Theme {
    pub fn radius(&self) -> Pixels {
        px(self.base.radius_px)
    }

    /// `.pill.<status>` colours.
    pub fn pill(&self, status: &str) -> PillColors {
        tokens::pill(status, &self.base)
    }

    /// A project stage's badge colours; an unknown stage gets the neutral badge.
    pub fn stage(&self, stage: &str) -> StageColors {
        let b = self.base;
        let (fg, dot, border) = match stage {
            "concept" => (0xb9a7f6, 0x8f7ac9, 0x3b3350),
            "planning" => (0x9db3e8, 0x6f8ec9, 0x2f3d55),
            "active" => (0x7fcf8c, b.green, 0x26452d),
            "maintenance" => (0xe5b865, b.amber, 0x4a3b1d),
            "paused" => (0xa1a7af, 0x7c838d, b.line),
            "archived" => (b.faint, 0x4d535c, 0x2b2e33),
            _ => (b.dim, b.faint, b.line),
        };
        StageColors { fg, dot, border }
    }

    /// The text colour of a `present::Tone`.
    pub fn tone(&self, tone: Tone) -> u32 {
        match tone {
            Tone::Normal => self.base.text,
            Tone::Faint => self.base.faint,
            Tone::Green => self.base.green,
            Tone::Red => self.base.red,
            Tone::Amber => self.base.amber,
            Tone::Accent => self.base.accent,
        }
    }
}

/// The type scale: the steps DESIGN.md lists, named by use.
pub mod text {
    use gpui::{px, Pixels};

    /// Pills, status-bar clocks, keycaps.
    pub fn badge() -> Pixels {
        px(10.5)
    }
    /// Metadata lines, the footer.
    pub fn small() -> Pixels {
        px(11.)
    }
    /// Mono text: branches, SHAs, diffs.
    pub fn mono() -> Pixels {
        px(11.5)
    }
    /// Buttons, tabs, banners, most controls.
    pub fn control() -> Pixels {
        px(12.)
    }
    /// Group heads.
    pub fn heading() -> Pixels {
        px(12.5)
    }
    /// The base size.
    pub fn body() -> Pixels {
        px(13.)
    }
    /// Screen titles.
    pub fn title() -> Pixels {
        px(16.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_is_built_on_the_shared_tokens() {
        assert_eq!(theme().base, DARK);
        assert_eq!(theme().button_plain.bg, DARK.panel_2);
        assert_eq!(theme().pill("running").fg, 0x62c46f);
        assert_eq!(theme().tone(Tone::Green), DARK.green);
    }
}
