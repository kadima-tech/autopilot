//! Colour tokens for native surfaces.
//!
//! `theme.tokens.css` pins the same `:root` values; the test reads it and
//! fails when a value here drifts from it. Colours are `0xRRGGBB`.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub bg: u32,
    pub panel: u32,
    pub panel_2: u32,
    pub panel_3: u32,
    pub line: u32,
    pub line_soft: u32,
    pub text: u32,
    pub dim: u32,
    pub faint: u32,
    pub accent: u32,
    pub accent_dim: u32,
    pub green: u32,
    pub amber: u32,
    pub red: u32,
    pub violet: u32,
    pub radius_px: f32,
}

pub const DARK: Tokens = Tokens {
    bg: 0x0c0d0f,
    panel: 0x121316,
    panel_2: 0x17191d,
    panel_3: 0x1d2025,
    line: 0x262930,
    line_soft: 0x1e2126,
    text: 0xe9eaed,
    dim: 0x9aa0a9,
    faint: 0x6a707a,
    accent: 0x6b96f5,
    accent_dim: 0x2a3a5e,
    green: 0x3fb950,
    amber: 0xd29922,
    red: 0xf2604a,
    violet: 0xa98bf5,
    radius_px: 6.0,
};

/// Native equivalents of the `--font` / `--mono` stacks.
pub const UI_FONT: &str = ".SystemUIFont";
pub const MONO_FONT: &str = "Menlo";

/// Colours for a status pill: text, border, background (`None` = panel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillColors {
    pub fg: u32,
    pub border: u32,
    pub bg: Option<u32>,
}

/// Mirrors the `.pill.<status>` rules in `styles.css`.
pub fn pill(status: &str, tokens: &Tokens) -> PillColors {
    let plain = PillColors {
        fg: tokens.dim,
        border: tokens.line,
        bg: None,
    };
    match status {
        "running" => PillColors {
            fg: 0x62c46f,
            border: 0x1e3a24,
            bg: Some(0x122114),
        },
        "needs_action" => PillColors {
            fg: 0xff8a72,
            border: 0x3d2220,
            bg: Some(0x241314),
        },
        "ready_to_merge" | "ready_for_review" => PillColors {
            fg: 0xb9a7f7,
            border: 0x322a4a,
            bg: Some(0x1c1830),
        },
        "backlog" => PillColors {
            fg: 0x9fb3bd,
            border: 0x263a42,
            bg: Some(0x111d22),
        },
        "in_progress" => PillColors {
            fg: 0x8fb0fa,
            border: tokens.accent_dim,
            bg: None,
        },
        "done" => PillColors {
            fg: 0x6fae7a,
            border: 0x233026,
            bg: None,
        },
        "failed" => PillColors {
            fg: 0xff8a72,
            ..plain
        },
        // An investigation part that asks, as the approval card tags it.
        "attention" => PillColors {
            fg: tokens.amber,
            ..plain
        },
        "cancelled" | "archived" => PillColors {
            fg: tokens.faint,
            ..plain
        },
        _ => plain,
    }
}

/// Mirrors `.board-column-dot.<status>` in `styles.css`.
pub fn board_column_dot(status: &str, tokens: &Tokens) -> u32 {
    match status {
        "backlog" => 0x71828c,
        "planned" => 0x7f8fb8,
        "in_progress" => tokens.accent,
        "in_review" => tokens.violet,
        "done" => tokens.green,
        _ => tokens.faint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn board_column_dots_follow_the_stylesheet() {
        assert_eq!(board_column_dot("backlog", &DARK), 0x71828c);
        assert_eq!(board_column_dot("planned", &DARK), 0x7f8fb8);
        assert_eq!(board_column_dot("in_progress", &DARK), DARK.accent);
        assert_eq!(board_column_dot("in_review", &DARK), DARK.violet);
        assert_eq!(board_column_dot("done", &DARK), DARK.green);
        assert_eq!(board_column_dot("cancelled", &DARK), DARK.faint);
    }
    fn css_root_tokens() -> HashMap<String, String> {
        let css = include_str!("theme.tokens.css");
        let start = css.find(":root {").expect(":root block");
        let end = start + css[start..].find('}').expect("end of :root");
        css[start..end]
            .lines()
            .filter_map(|line| {
                let line = line.trim().strip_prefix("--")?;
                let (name, value) = line.split_once(':')?;
                Some((
                    name.trim().to_owned(),
                    value.trim().trim_end_matches(';').to_owned(),
                ))
            })
            .collect()
    }

    fn hex(value: &str) -> u32 {
        u32::from_str_radix(value.trim_start_matches('#'), 16).expect("hex colour")
    }

    #[test]
    fn tokens_match_the_pinned_design_tokens() {
        let css = css_root_tokens();
        let expect = [
            ("bg", DARK.bg),
            ("panel", DARK.panel),
            ("panel-2", DARK.panel_2),
            ("panel-3", DARK.panel_3),
            ("line", DARK.line),
            ("line-soft", DARK.line_soft),
            ("text", DARK.text),
            ("dim", DARK.dim),
            ("faint", DARK.faint),
            ("accent", DARK.accent),
            ("accent-dim", DARK.accent_dim),
            ("green", DARK.green),
            ("amber", DARK.amber),
            ("red", DARK.red),
            ("violet", DARK.violet),
        ];
        for (name, value) in expect {
            let css_value = css
                .get(name)
                .unwrap_or_else(|| panic!("--{name} missing from styles.css"));
            assert_eq!(
                hex(css_value),
                value,
                "--{name} drifted from theme.tokens.css"
            );
        }
        assert_eq!(css.get("radius").map(String::as_str), Some("6px"));
    }

    #[test]
    fn unknown_statuses_get_a_neutral_pill() {
        assert_eq!(pill("whatever", &DARK).fg, DARK.dim);
        assert_eq!(pill("running", &DARK).fg, 0x62c46f);
    }
}
