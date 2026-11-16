//! The Integrations tab: the connection panel of each tracker the plugins in
//! effect provide, the forge providers and the repository links.
//!
//! A tracker's panel is its plugin's own where it contributes one into
//! [`SLOT`], and the generic settings panel otherwise. The screen drops the
//! panels when the project or the tab changes, which drops anything a panel
//! was waiting on with it.

use super::{columns, empty, panel, prose, ProjectsScreen};
use autopilot_shared::api::Project;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Tag;
use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, Window};

/// The slot a tracker's connection panel fills.
pub const SLOT: &str = "integrations";

impl ProjectsScreen {
    pub(super) fn integrations_tab(
        &mut self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let mut wide: Vec<AnyElement> = self
            .trackers
            .elements(&project.id, window, cx)
            .into_iter()
            .map(IntoElement::into_any_element)
            .collect();
        if wide.is_empty() {
            wide.push(
                panel("Trackers", None, Vec::new())
                    .child(empty(
                        "No plugin that provides a tracker is turned on. Turn one on in Settings → Plugins.",
                    ))
                    .into_any_element(),
            );
        }

        let mut forges = panel("Forge integrations", Some(self.providers.len()), Vec::new());
        forges =
            if self.providers.is_empty() {
                forges.child(empty("No provider status has been read yet."))
            } else {
                forges.child(div().flex().flex_wrap().gap(px(8.)).children(
                    self.providers.iter().map(|p| {
                        div()
                            .w(px(220.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .px(px(10.))
                            .py(px(9.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(color(if p.available {
                                base.accent_dim
                            } else {
                                base.line_soft
                            }))
                            .bg(color(base.panel_2))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(text::control())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if p.label.is_empty() {
                                        p.id.clone()
                                    } else {
                                        p.label.clone()
                                    })
                                    .child(Tag::new(if p.available {
                                        "connected"
                                    } else {
                                        "unavailable"
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(color(base.dim))
                                    .child(p.detail.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(color(base.faint))
                                    .child(format!(
                                        "{} · {}",
                                        if p.capabilities.push {
                                            "push"
                                        } else {
                                            "no push"
                                        },
                                        if p.capabilities.change_requests {
                                            "change requests"
                                        } else {
                                            "no change requests"
                                        }
                                    )),
                            )
                    }),
                ))
            };

        let mut links = panel("Repository links", None, Vec::new());
        links = if project.repositories.is_empty() {
            links.child(prose(
                "Add a repository before linking a forge integration.",
            ))
        } else {
            links.child(div().flex().flex_col().gap(px(4.)).children(
                project.repositories.iter().map(|repo| {
                    div()
                        .flex()
                        .justify_between()
                        .text_size(text::control())
                        .child(repo.name.clone())
                        .child(
                            div()
                                .text_color(color(if repo.has_remote {
                                    base.green
                                } else {
                                    base.faint
                                }))
                                .child(if repo.has_remote {
                                    repo.provider.clone()
                                } else {
                                    "local".to_owned()
                                }),
                        )
                }),
            ))
        };

        wide.push(forges.into_any_element());
        columns(wide, vec![links.into_any_element()])
        .into_any_element()
    }
}
