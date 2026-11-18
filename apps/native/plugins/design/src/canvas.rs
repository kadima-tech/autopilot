//! The Design screen's History tab and the four tabs that were the web's
//! canvas rail (Options, Brief, Current state, Spec), read from the review
//! record the chat's backend loads.

use super::preview::CARD_PREVIEW_HEIGHT;
use super::DesignScreen;
use autopilot_kit::cards::{self, card, hint, row, title};
use autopilot_kit::screen::{section_head, tab_body};
use autopilot_shared::design::{
    choose_label, selection_label, stage_label, visual_options, DesignReview, DesignTab,
    DesignVersion,
};
use autopilot_shared::present::{now_seconds, plural, relative_time};
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{markdown, Banner, Button, EmptyNote, Pill, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Div, SharedString};

fn note(text_: impl Into<SharedString>) -> AnyElement {
    EmptyNote::new(text_).into_any_element()
}

fn list(label: &str, items: &[String], empty: &str) -> Div {
    div()
        .flex_1()
        .min_w(px(160.))
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(title(label.to_owned()))
        .when(items.is_empty(), |el| el.child(hint(empty.to_owned())))
        .children(items.iter().map(|item| cards::dim(format!("• {item}"))))
}

impl DesignScreen {
    pub(super) fn markdown(&self, body: &str, id: &str) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .line_height(px(19.))
            .text_size(text::body())
            .children(markdown::render(body, id, &self.links))
    }

    pub(super) fn render_history(
        &self,
        review: Option<&DesignReview>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = tab_body("design-history").child(hint(
            "Every reviewed output stays here. A new direction set replaces the options; it never rewrites this history.",
        ));
        let Some(review) = review else {
            return body.child(note("Loading design…")).into_any_element();
        };
        let now = now_seconds();
        let base = theme().base;
        let rows = review.versions.iter().rev().map(|version| {
            let tab = DesignTab::for_stage(&version.stage);
            let meta = [
                relative_time(&version.created_at, now),
                version.status.clone(),
                version.harness.clone(),
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            div()
                .id(SharedString::from(format!("history-{}", version.id)))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(7.))
                .rounded(theme().radius())
                .border_1()
                .border_color(color(base.line_soft))
                .cursor_pointer()
                .hover(move |el| el.bg(color(base.panel_2)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_tab(tab, cx)))
                .child(Tag::new(stage_label(&version.stage)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(title(format!(
                            "v{} · {}",
                            version.version, version.artifact.title
                        )))
                        .child(hint(meta)),
                )
                .child(hint(format!("{} ›", tab.label())))
        });
        let rows: Vec<AnyElement> = rows.map(IntoElement::into_any_element).collect();
        body.when(rows.is_empty(), |el| {
            el.child(note(
                "No stage has run yet. Start discovery from the Conversation tab.",
            ))
        })
        .children(rows)
        .when(!review.gates.is_empty(), |el| {
            el.child(div().pt(px(6.)).child(section_head("Gate decisions", None)))
                .children(review.gates.iter().map(|gate| {
                    card()
                        .flex_none()
                        .child(
                            row()
                                .child(title(format!(
                                    "{} {}",
                                    gate.gate.to_uppercase(),
                                    gate.decision
                                )))
                                .child(hint(relative_time(&gate.created_at, now)))
                                .when_some(gate.direction_id.clone(), |el, id| {
                                    el.child(Tag::new(id))
                                }),
                        )
                        .when(!gate.note.is_empty(), |el| {
                            el.child(cards::dim(gate.note.clone()))
                        })
                }))
        })
        .into_any_element()
    }

    /// One canvas tab under the canvas head and the grounding warning.
    pub(super) fn render_canvas(
        &self,
        tab: DesignTab,
        review: Option<&DesignReview>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(review) = review else {
            return tab_body("design-canvas")
                .child(note("Loading design…"))
                .into_any_element();
        };
        let base = theme().base;
        let directions = review.directions();
        let spec = review.shown_spec();
        let options = directions.map(visual_options).unwrap_or_default();
        let count = if options.is_empty() {
            usize::from(spec.is_some())
        } else {
            options.len()
        };
        let set = match (directions, spec) {
            (Some(set), _) => format!("Set v{}", set.version),
            (None, Some(spec)) => format!("Spec v{}", spec.version),
            _ => "No designs".to_owned(),
        };
        let (grounding, provisional) = review.grounding_tag();
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .py(px(8.))
            .border_b_1()
            .border_color(color(base.line_soft))
            .text_size(text::control())
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Design canvas"),
            )
            .child(
                div()
                    .text_color(color(base.dim))
                    .child(format!("{set} · {count} option{}", plural(count))),
            )
            .child(Pill::new(
                if provisional { "needs_action" } else { "done" },
                grounding,
            ))
            .child(div().flex_1())
            .child(hint(if review.handed_off() {
                "Spec pinned · engineering starts separately"
            } else {
                "Picking pins the spec · no worker starts"
            }))
            .child(
                Button::new("design-gallery", "Open gallery")
                    .disabled(options.is_empty())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_gallery(cx))),
            );

        let mut body = tab_body("design-canvas");
        if let Some(warning) = review.grounding_warning() {
            let mut banner = Banner::warning(warning);
            if tab != DesignTab::CurrentState {
                banner = banner.action(
                    Button::new("design-review-current", "Review current state").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_tab(DesignTab::CurrentState, cx)
                        }),
                    ),
                );
            }
            body = body.child(banner);
        }
        if review.handed_off() {
            let pinned = match &review.pinned_spec {
                Some(spec) => format!("Pinned {} (v{}).", spec.artifact.title, spec.version),
                None => "The chosen design is pinned to the implementation ticket.".to_owned(),
            };
            body = body.child(Banner::neutral(format!(
                "Handed off. {pinned} The design ticket is done; engineering starts separately."
            )));
        }
        let content = match tab {
            DesignTab::Options => self.render_options(review, cx),
            DesignTab::Brief => {
                let (brief, key) = review.current_brief();
                match brief.trim() {
                    "" => note("No brief yet. Start discovery and the agent writes one."),
                    brief => self
                        .markdown(brief, &format!("design-brief-{key}"))
                        .into_any_element(),
                }
            }
            DesignTab::CurrentState => self.render_current_state(review),
            _ => match spec {
                Some(spec) => self.render_spec(spec, cx),
                None => div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(title("No spec yet"))
                    .child(cards::dim(
                        "Choosing an option pins its spec here. The brief and the options stay one tab away while you talk it through.",
                    ))
                    .into_any_element(),
            },
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(head)
            .child(body.child(content))
            .into_any_element()
    }

    fn render_options(&self, review: &DesignReview, cx: &mut Context<Self>) -> AnyElement {
        let Some(set) = review.directions() else {
            if let Some(spec) = review.shown_spec() {
                return self.render_spec(spec, cx);
            }
            let active = review.active().is_some();
            let session = review.session();
            return div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(title(if active {
                    "The agent is drawing the options"
                } else {
                    "No designs yet"
                }))
                .child(cards::dim(if active {
                    format!(
                        "This iteration asks for {} direction{}. They will appear here when the agent finishes; you can keep talking in Conversation meanwhile.",
                        session.requested_count,
                        plural(session.requested_count)
                    )
                } else {
                    "Start discovery from the Conversation tab and the agent will work out the brief, challenge it and come back with the requested number of directions."
                        .to_owned()
                }))
                .into_any_element();
        };
        let options = visual_options(set);
        let chosen = review.chosen_direction_id.as_deref();
        let handed_off = review.handed_off();
        let can_select = review.can_select() && self.selection_pending.is_none();
        let can_pick = review.can_pick() && self.picking.is_none();
        let prototype = review.prototype();
        let card_html = review.mode == "html-prototype";
        let sets = review
            .versions
            .iter()
            .filter(|v| v.stage == "directions")
            .count();
        let cards: Vec<AnyElement> = options
            .iter()
            .enumerate()
            .map(|(ix, option)| {
                let is_chosen = chosen == Some(option.id.as_str());
                let selection = review.selection(&option.id);
                let kept = selection
                    .as_ref()
                    .is_some_and(|selection| selection.decision == "keep");
                let discarded = selection
                    .as_ref()
                    .is_some_and(|selection| selection.decision == "discard");
                let pending = self.picking.as_deref() == Some(option.id.as_str());
                let selection_pending =
                    self.selection_pending.as_deref() == Some(option.id.as_str());
                let (pick, reference, all) = (option.clone(), option.clone(), options.clone());
                let keep = option.clone();
                let discard = option.clone();
                let prototype_ready = prototype.state == "available"
                    && prototype.direction_id.as_deref() == Some(option.id.as_str());
                let can_build = review.can_prototype(&option.id) && !pending;
                card()
                    .flex_none()
                    .flex_basis(px(300.))
                    .when(is_chosen, |el| el.border_color(color(theme().base.accent)))
                    .child(self.option_preview(option, CARD_PREVIEW_HEIGHT, "option"))
                    .child(title(option.name.clone()))
                    .child(cards::dim(option.summary.clone()))
                    .child(
                        row()
                            .child(Tag::new(selection_label(selection.as_ref())))
                            .child(div().flex_1())
                            .child(self.full_screen_button(
                                SharedString::from(format!("option-full-{}", option.id)),
                                move |this, cx| this.open_option(&all, ix, cx),
                                cx,
                            ))
                            .child(
                                Button::new(
                                    SharedString::from(format!("option-reference-{}", option.id)),
                                    "Reference",
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, window, cx| {
                                        this.reference(&reference, window, cx)
                                    },
                                )),
                            ),
                    )
                    .child(
                        row()
                            .child(
                                Button::new(
                                    SharedString::from(format!("option-keep-{}", option.id)),
                                    if kept { "Kept" } else { "Keep" },
                                )
                                .disabled(!can_select || kept || selection_pending)
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.select_direction(&keep, "keep", cx)
                                    },
                                )),
                            )
                            .child(
                                Button::new(
                                    SharedString::from(format!("option-discard-{}", option.id)),
                                    if discarded { "Discarded" } else { "Discard" },
                                )
                                .disabled(!can_select || discarded || selection_pending)
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.select_direction(&discard, "discard", cx)
                                    },
                                )),
                            )
                            .child(div().flex_1())
                            .child(if card_html {
                                if prototype_ready {
                                    Button::new(
                                        SharedString::from(format!(
                                            "option-open-prototype-{}",
                                            option.id
                                        )),
                                        "Open prototype",
                                    )
                                    .primary()
                                    .on_click(cx.listener(
                                        |this, _: &ClickEvent, _, cx| {
                                            this.set_tab(DesignTab::Spec, cx)
                                        },
                                    ))
                                } else {
                                    Button::new(
                                        SharedString::from(format!(
                                            "option-prototype-{}",
                                            option.id
                                        )),
                                        "Build prototype",
                                    )
                                    .primary()
                                    .pending(pending)
                                    .pending_label("Building…")
                                    .disabled(!can_build || handed_off)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.build_prototype(&pick, cx)
                                        },
                                    ))
                                }
                            } else {
                                Button::new(
                                    SharedString::from(format!("option-choose-{}", option.id)),
                                    choose_label(is_chosen, handed_off),
                                )
                                .primary()
                                .pending(pending)
                                .pending_label("Choosing…")
                                .disabled(!can_pick || is_chosen || handed_off)
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| this.pick(pick.clone(), cx),
                                ))
                            }),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(cards::dim(if card_html {
                "Keep the directions worth carrying forward, discard the rest, then build a clickable prototype for a kept direction. Building records G2; G3 still pins the reviewed prototype."
            } else {
                "Keep the directions worth carrying forward, then choose one to pin the annotated spec. Keep/discard decisions are separate from the exact-artifact approval."
            }))
            .child(div().flex().flex_wrap().gap(px(10.)).children(cards))
            .child(hint(format!(
                "{} · {} option{} in this set.",
                autopilot_shared::design::count_label(review),
                options.len(),
                plural(options.len())
            )))
            .when(sets > 1, |el| {
                el.child(hint(format!(
                    "{} earlier set{} in History; earlier directions remain viewable there.",
                    sets - 1,
                    if sets == 2 { " is" } else { "s are" }
                )))
            })
            .into_any_element()
    }

    fn render_spec(&self, spec: &DesignVersion, cx: &mut Context<Self>) -> AnyElement {
        let now = now_seconds();
        let artifact = &spec.artifact;
        let mut meta = format!("v{} · {}", spec.version, spec.status);
        if let Some(at) = &spec.approved_at {
            meta.push_str(&format!(" · {}", relative_time(at, now)));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                row()
                    .child(title(artifact.title.clone()))
                    .child(hint(meta))
                    .when_some(artifact.prototype.clone(), |el, link| {
                        el.child(Tag::new("Prototype"))
                            .child(hint(format!(
                                "from {} · iteration {}",
                                link.direction_name, link.iteration
                            )))
                    })
                    .child(div().flex_1())
                    .child({
                        let version = spec.clone();
                        self.full_screen_button(
                            "spec-full",
                            move |this, cx| this.open_version(&version, cx),
                            cx,
                        )
                    }),
            )
            .when(
                artifact.format == "html" && artifact.prototype.is_none(),
                |el| {
                    el.child(Banner::warning(
                        "This HTML artifact is not linked to a source direction and iteration, so it is not presented as a reviewed clickable prototype.",
                    ))
                },
            )
            .child(if artifact.format == "html" {
                self.spec_preview(spec)
            } else {
                self.markdown(&artifact.body, &format!("design-spec-{}", spec.id))
                    .into_any_element()
            })
            .when(!artifact.annotations.is_empty(), |el| {
                el.child(section_head("Annotations", None)).children(
                    artifact.annotations.iter().map(|annotation| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(title(format!("{} · {}", annotation.id, annotation.target)))
                            .child(cards::dim(annotation.note.clone()))
                    }),
                )
            })
            .into_any_element()
    }

    fn render_current_state(&self, review: &DesignReview) -> AnyElement {
        let state = review.current_state();
        let base = theme().base;
        let provenance = match &state.provenance {
            Some(p) => row()
                .child(Tag::new(p.repository.name.clone()))
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(text::small())
                        .child(p.short_commit.clone()),
                )
                .child(hint(p.git_ref.clone()))
                .child(hint(format!("captured {}", p.captured_at)))
                .child(match p.commit_matches_runtime {
                    Some(false) => Pill::new("failed", "running build differs"),
                    Some(true) => Pill::new("done", "matches running build"),
                    None => Pill::new("idle", "running build unverified"),
                })
                .into_any_element(),
            None => Banner::neutral(
                "No named commit. This pass has no current-product grounding, so the proposal is provisional and must not present invented UI as the current state.",
            )
            .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                row()
                    .child(section_head("Current state", None))
                    .child(Pill::new(
                        if state.provisional { "needs_action" } else { "done" },
                        if state.provisional { "Provisional" } else { "Grounded" },
                    )),
            )
            .child(hint(
                "The existing product this design starts from. Screenshots, components, tokens and conventions are pinned to the named commit and are evidence for this pass, not a second design system.",
            ))
            .child(provenance)
            .when(state.provisional, |el| {
                el.child(Banner::warning(
                    "Grounding is incomplete. The missing evidence is listed below and the proposal stays provisional until it is captured or the reviewer answers the open question.",
                ))
            })
            .child(section_head(format!("Screenshots · {}", state.screenshots.len()), None))
            .child(if state.screenshots.is_empty() {
                cards::dim(
                    "No screenshots were captured for this pass. The artifact says what is missing instead of substituting a mock of the current product.",
                )
                .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(state.screenshots.iter().map(|shot| {
                        row()
                            .child(title(shot.name.clone()))
                            .child(hint(if shot.route.is_empty() {
                                "no route".to_owned()
                            } else {
                                shot.route.clone()
                            }))
                            .child(hint("image in web"))
                    }))
                    .into_any_element()
            })
            .child(section_head("Reuse / change / add", None))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.))
                    .child(list("Reuse", &state.reuse, "Nothing claimed yet."))
                    .child(list("Change", &state.change, "No existing surface named."))
                    .child(list("Add", &state.add, "Nothing new claimed.")),
            )
            .when(!state.new_patterns.is_empty(), |el| {
                el.child(section_head("Why an existing pattern is insufficient", None))
                    .children(state.new_patterns.iter().map(|pattern| {
                        div()
                            .flex()
                            .flex_col()
                            .child(title(pattern.name.clone()))
                            .child(cards::dim(pattern.why_existing_insufficient.clone()))
                    }))
            })
            .when(!state.missing.is_empty(), |el| {
                el.child(section_head(
                    format!("Missing current-product evidence · {}", state.missing.len()),
                    None,
                ))
                .children(state.missing.iter().map(|missing| {
                    row()
                        .child(Tag::new(missing.kind.clone()))
                        .child(div().text_color(color(base.dim)).child(missing.detail.clone()))
                        .when_some(missing.route.clone(), |el, route| {
                            el.child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(text::small())
                                    .child(route),
                            )
                        })
                }))
            })
            .when_some(state.inventory, |el, (components, tokens, conventions)| {
                el.child(hint(format!(
                    "Inventory: {components} components, {tokens} tokens, {conventions} conventions from the grounding pack."
                )))
            })
            .into_any_element()
    }
}
