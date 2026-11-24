//! A repeat report's investigation on the ticket page, inside the Now
//! section: the earlier attempts, why their fixes didn't hold (once the
//! investigation run wrote it) and what it saw. Wording comes from the server
//! and `autopilot_shared::planning::investigation`; this only draws it.

use super::discovery::{dim, heading, panel, subheading};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::planning::investigation;
use autopilot_ui::theme::{color, text, theme};
use gpui::{div, prelude::*, px, AnyElement};

pub(super) fn render_investigation(task: &ProjectTask) -> Option<AnyElement> {
    let shown = investigation::panel(task)?;
    let base = theme().base;
    let tone = if shown.needs_you {
        base.amber
    } else if shown.recorded {
        base.green
    } else {
        base.accent
    };
    let block = panel(if shown.recorded { base.line } else { tone })
        .child(heading(&shown.heading, tone))
        .children(shown.earlier.map(dim))
        .child(div().text_color(color(base.text)).child(shown.body))
        .when(!shown.evidence.is_empty(), |el| {
            el.child(
                div()
                    .pt(px(4.))
                    .child(subheading("What the investigation saw")),
            )
            .children(shown.evidence.into_iter().map(|line| {
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(format!("• {line}"))
            }))
        });
    Some(block.into_any_element())
}
