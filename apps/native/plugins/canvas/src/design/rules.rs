//! The interface rules a design is held to, checked against its layout and
//! the design tokens: spacing on the grid, text on the type scale, readable
//! contrast, targets large enough to hit, a label on everything a pointer or
//! a screen reader needs one for, and nothing spilling out of its box.

use super::layout::{visit, Boxed};
use super::{contrast, Colour, Kind, Node, Tokens};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Grid,
    TypeScale,
    Contrast,
    Target,
    Label,
    Overflow,
}

impl Rule {
    pub fn label(self) -> &'static str {
        match self {
            Rule::Grid => "Spacing",
            Rule::TypeScale => "Type scale",
            Rule::Contrast => "Contrast",
            Rule::Target => "Target size",
            Rule::Label => "Label",
            Rule::Overflow => "Overflow",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub node: String,
    pub rule: Rule,
    pub message: String,
}

fn points(value: f64) -> String {
    let rounded = (value * 10.).round() / 10.;
    if rounded.fract() == 0. {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded}")
    }
}

fn has_text(node: &Node) -> bool {
    node.outline()
        .iter()
        .any(|(_, n)| n.kind == Kind::Text && !n.text.trim().is_empty())
}

/// Every place the design breaks a rule, in the order the elements are drawn.
pub fn check(root: &Node, laid: &Boxed, tokens: &Tokens) -> Vec<Issue> {
    let mut issues = Vec::new();
    let scale = tokens.scale_sizes();
    let grid = tokens.grid.max(1.);
    visit(root, laid, &mut |v| {
        let node = v.node;
        let mut flag = |rule: Rule, message: String| {
            issues.push(Issue {
                node: node.id.clone(),
                rule,
                message,
            })
        };

        if node.is_box() {
            let off = |value: f64| (value / grid - (value / grid).round()).abs() > 1e-6;
            if off(node.gap) {
                flag(
                    Rule::Grid,
                    format!(
                        "Gap {} is off the {}pt grid.",
                        points(node.gap),
                        points(grid)
                    ),
                );
            }
            if node.padding.iter().any(|side| off(*side)) {
                let sides: Vec<String> = node.padding.iter().map(|s| points(*s)).collect();
                flag(
                    Rule::Grid,
                    format!(
                        "Padding {} is off the {}pt grid.",
                        sides.join(" "),
                        points(grid)
                    ),
                );
            }
        }

        if node.kind == Kind::Text {
            let face = v.boxed.face.unwrap_or_else(|| tokens.face(node));
            if let Some(style) = node.text_style.as_deref() {
                if !tokens.type_scale.is_empty() && !tokens.type_scale.contains_key(style) {
                    flag(Rule::TypeScale, format!("“{style}” is not a text style."));
                }
            }
            if node.font_size.is_some()
                && !scale.is_empty()
                && !scale.iter().any(|size| (size - face.size).abs() < 0.01)
            {
                flag(
                    Rule::TypeScale,
                    format!("{}pt is not on the type scale.", points(face.size)),
                );
            }
            if !node.text.trim().is_empty() {
                let backdrop = v
                    .ancestors
                    .iter()
                    .fold(Colour::WHITE, |under, (ancestor, _)| {
                        match tokens.colour(ancestor.fill.as_deref()) {
                            Some(fill) => fill.over(under),
                            None => under,
                        }
                    });
                let ink = tokens.text_colour(node).over(backdrop);
                let ratio = contrast(ink, backdrop);
                let large = face.size >= 24. || (face.size >= 18.66 && face.weight >= 700);
                let needed = if large {
                    tokens.contrast.large
                } else {
                    tokens.contrast.body
                };
                if ratio + 1e-9 < needed {
                    flag(
                        Rule::Contrast,
                        format!(
                            "Contrast {:.1}:1 is below the {}:1 {} text needs.",
                            ratio,
                            points(needed),
                            if large { "large" } else { "body" }
                        ),
                    );
                }
            }
            if v.boxed
                .lines
                .iter()
                .any(|line| line.width > v.boxed.w + 0.5)
            {
                flag(
                    Rule::Overflow,
                    "A word is wider than the text's box.".to_owned(),
                );
            }
        }

        if node.is_interactive() {
            let (w, h) = (v.rect.width(), v.rect.height());
            let least = tokens.min_target;
            if w + 1e-9 < least || h + 1e-9 < least {
                flag(
                    Rule::Target,
                    format!(
                        "Target is {} × {}; make it at least {} × {}.",
                        points(w),
                        points(h),
                        points(least),
                        points(least)
                    ),
                );
            }
        }

        let named = !node.name.trim().is_empty() || !node.alt.trim().is_empty();
        let unlabeled = match (node.kind, node.role.as_str()) {
            (Kind::Image, _) if node.alt.trim().is_empty() && node.role != "decorative" => {
                Some("The image has no alt text.")
            }
            (_, "iconButton") if !named && !has_text(node) => {
                Some("The icon button has no label; give it a name.")
            }
            (_, "button" | "link" | "tab" | "menuItem") if !named && !has_text(node) => {
                Some("It has no label.")
            }
            (_, "input" | "textarea" | "select") if !named && !has_text(node) => {
                Some("The field has no label or placeholder.")
            }
            _ => None,
        };
        if let Some(message) = unlabeled {
            flag(Rule::Label, message.to_owned());
        }

        if let Some((parent, outer)) = v.ancestors.last() {
            let r = v.rect;
            let spill = [
                outer.min_x - r.min_x,
                outer.min_y - r.min_y,
                r.max_x - outer.max_x,
                r.max_y - outer.max_y,
            ]
            .into_iter()
            .fold(0., f64::max);
            if spill > 0.5 {
                flag(
                    Rule::Overflow,
                    format!("It spills {}pt out of {}.", points(spill), parent.label()),
                );
            }
        }
    });
    issues
}

#[cfg(test)]
mod tests {
    use super::super::layout::{layout, tests::Mono};
    use super::super::tests::tokens;
    use super::*;
    use serde_json::json;

    fn issues(value: serde_json::Value) -> Vec<(String, Rule, String)> {
        let node = Node::read(&value).unwrap();
        let tokens = tokens();
        let laid = layout(&node, &tokens, &mut Mono);
        check(&node, &laid, &tokens)
            .into_iter()
            .map(|issue| (issue.node, issue.rule, issue.message))
            .collect()
    }

    #[test]
    fn a_design_that_keeps_the_rules_has_no_issues() {
        let found = issues(json!({
            "id": "root", "type": "box", "width": 400, "height": 300, "fill": "background", "padding": 24, "gap": 16,
            "children": [
                { "id": "t", "type": "text", "text": "Sign in", "textStyle": "title" },
                { "id": "b", "type": "box", "role": "button", "width": "hug", "padding": [12, 16], "fill": "primary",
                  "children": [{ "type": "text", "text": "Go", "textStyle": "label", "color": "onPrimary" }] },
                { "id": "i", "type": "image", "width": 40, "height": 40, "alt": "Logo" }
            ]
        }));
        assert_eq!(found, vec![]);
    }

    #[test]
    fn spacing_off_the_grid_and_sizes_off_the_scale_are_flagged() {
        let found = issues(json!({
            "id": "root", "type": "box", "padding": [10, 16], "gap": 6,
            "children": [
                { "id": "t", "type": "text", "text": "Hi", "fontSize": 17 },
                { "id": "u", "type": "text", "text": "Hi", "textStyle": "huge" }
            ]
        }));
        let rules: Vec<_> = found
            .iter()
            .map(|(id, rule, _)| (id.as_str(), *rule))
            .collect();
        assert_eq!(
            rules,
            [
                ("root", Rule::Grid),
                ("root", Rule::Grid),
                ("t", Rule::TypeScale),
                ("u", Rule::TypeScale)
            ]
        );
        assert_eq!(found[0].2, "Gap 6 is off the 4pt grid.");
        assert_eq!(found[1].2, "Padding 10 16 10 16 is off the 4pt grid.");
        assert_eq!(found[2].2, "17pt is not on the type scale.");
    }

    #[test]
    fn faint_text_fails_contrast_against_what_is_under_it() {
        let found = issues(json!({
            "type": "box", "fill": "#ffffff",
            "children": [
                { "id": "faint", "type": "text", "text": "Hint", "color": "#aaaaaa" },
                { "id": "big", "type": "text", "text": "Big", "color": "#888888", "fontSize": 28 },
                { "type": "box", "fill": "primary", "children": [{ "id": "dark", "type": "text", "text": "x", "color": "#000000" }] }
            ]
        }));
        let ids: Vec<_> = found
            .iter()
            .filter(|(_, rule, _)| *rule == Rule::Contrast)
            .map(|(id, _, _)| id.as_str())
            .collect();
        assert_eq!(
            ids,
            ["faint", "dark"],
            "28pt grey passes the large-text bar"
        );
        assert!(found[0]
            .2
            .starts_with("Contrast 2.3:1 is below the 4.5:1 body text needs"));
    }

    #[test]
    fn small_or_unlabelled_targets_are_flagged() {
        let found = issues(json!({
            "type": "box",
            "children": [
                { "id": "tiny", "type": "box", "role": "button", "width": 60, "height": 16, "children": [{ "id": "go", "type": "text", "text": "Go" }] },
                { "id": "bare", "type": "box", "role": "iconButton", "width": 32, "height": 32, "children": [{ "type": "icon", "icon": "close" }] },
                { "id": "field", "type": "box", "role": "input", "height": 40 },
                { "id": "pic", "type": "image" }
            ]
        }));
        let rules: Vec<_> = found
            .iter()
            .map(|(id, rule, _)| (id.as_str(), *rule))
            .collect();
        assert_eq!(
            rules,
            [
                ("tiny", Rule::Target),
                ("go", Rule::Overflow),
                ("bare", Rule::Label),
                ("field", Rule::Label),
                ("pic", Rule::Label)
            ]
        );
        assert_eq!(found[0].2, "Target is 60 × 16; make it at least 24 × 24.");
    }

    #[test]
    fn what_spills_out_of_its_box_is_flagged() {
        let found = issues(json!({
            "type": "box", "name": "Screen", "width": 100, "height": 100, "layout": "row",
            "children": [
                { "id": "wide", "type": "box", "width": 140, "height": 10 },
                { "id": "word", "type": "text", "text": "Supercalifragilistic", "width": 30 }
            ]
        }));
        let rules: Vec<_> = found
            .iter()
            .map(|(id, rule, _)| (id.as_str(), *rule))
            .collect();
        assert_eq!(
            rules,
            [
                ("wide", Rule::Overflow),
                ("word", Rule::Overflow),
                ("word", Rule::Overflow)
            ]
        );
        assert_eq!(found[0].2, "It spills 40pt out of Screen.");
    }
}
