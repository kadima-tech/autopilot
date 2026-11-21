//! The Memory tab: project memory search, a memory's detail with its
//! correction, sharing and rebuild, and the workers' starting contexts.

use super::tabs::note;
use super::{Loaded, PlanningScreen};
use autopilot_kit::cards::{self, card, hint, row, title};
use autopilot_kit::screen::{self, section_head, tab_body};
use autopilot_shared::memory::{
    embedding_hint, empty_message, filter_value, forget_body, index_label, match_line, origin_line,
    MEMORY_FILTERS,
};
use autopilot_shared::present::{now_seconds, relative_time};
use autopilot_ui::choice::ChoiceBuilder;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{Banner, Button, Count, Pill, Segmented, Tag};
use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClickEvent, Context, SharedString};

impl PlanningScreen {
    pub(super) fn load_memory(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.memory.loading {
            return;
        }
        if self.memory.key != project {
            self.memory = Loaded {
                key: project.clone(),
                ..Default::default()
            };
        }
        self.memory.loading = true;
        let query = self.memory_query.read(cx).text().trim().to_owned();
        let status = filter_value(self.memory_status).to_owned();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.memories(&project, &query, &status),
            |this, result, _| {
                this.memory.loading = false;
                match result {
                    Ok(response) => {
                        this.memory.value = Some(response);
                        this.memory.error = None;
                        this.memory_stale = false;
                    }
                    Err(error) => this.memory.error = Some(error.to_string()),
                }
            },
        );
    }

    pub(super) fn load_memory_contexts(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| client.memory_worker_contexts(&project),
            |this, result, _| {
                if let Ok(contexts) = result {
                    this.memory_contexts = contexts;
                }
            },
        );
    }

    pub(super) fn open_memory(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.memory_detail.key != id {
            self.memory_detail = Loaded {
                key: id.clone(),
                ..Default::default()
            };
        }
        self.memory_detail.loading = true;
        self.memory_error = None;
        let request = id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.memory(&project, &request),
            move |this, result, cx| {
                this.memory_detail.loading = false;
                match result {
                    Ok(detail) => {
                        let statement = detail.memory.statement.clone();
                        this.memory_correction
                            .update(cx, |input, cx| input.set_text(statement, cx));
                        this.memory_reason
                            .update(cx, |input, cx| input.set_text("", cx));
                        this.memory_detail.value = Some(detail);
                        this.memory_detail.error = None;
                    }
                    Err(error) => this.memory_detail.error = Some(error.to_string()),
                }
            },
        );
    }

    pub(super) fn correct_memory(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.memory_detail.value.clone() else {
            return;
        };
        let statement = self.memory_correction.read(cx).text().trim().to_owned();
        let reason = self.memory_reason.read(cx).text().trim().to_owned();
        let reason = if reason.is_empty() {
            "Corrected by the user".to_owned()
        } else {
            reason
        };
        let body = autopilot_shared::memory::correction_body(
            Some(statement.as_str()),
            None,
            &reason,
            detail.memory.revision,
            false,
        );
        self.send_memory_correction(detail.memory.id.clone(), body, cx);
    }

    /// Forget a claim: it is retired, so later recall leaves it out, and its
    /// history stays readable under the Retired filter.
    pub(super) fn forget_memory(&mut self, id: String, revision: i64, cx: &mut Context<Self>) {
        self.send_memory_correction(id, forget_body(revision), cx);
    }

    fn send_memory_correction(
        &mut self,
        id: String,
        body: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.memory_busy {
            return;
        }
        self.memory_busy = true;
        self.memory_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.correct_memory(&project, &id, body),
            move |this, result, cx| {
                this.memory_busy = false;
                match result {
                    Ok(detail) => {
                        if this.memory_detail.key == detail.memory.id {
                            let statement = detail.memory.statement.clone();
                            this.memory_correction
                                .update(cx, |input, cx| input.set_text(statement, cx));
                            this.memory_detail.value = Some(detail);
                        }
                        this.load_memory(cx);
                    }
                    Err(error) => this.memory_error = Some(error.message()),
                }
            },
        );
    }

    pub(super) fn share_memory(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(detail)) =
            (self.project.clone(), self.memory_detail.value.clone())
        else {
            return;
        };
        let target = self.memory_share.read(cx).text().trim().to_owned();
        if target.is_empty() || self.memory_busy {
            return;
        }
        let id = detail.memory.id.clone();
        self.memory_busy = true;
        self.memory_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.share_memory(&project, &id, &target),
            move |this, result, cx| {
                this.memory_busy = false;
                match result {
                    Ok(detail) => {
                        this.memory_detail.value = Some(detail);
                        this.memory_share
                            .update(cx, |input, cx| input.set_text("", cx));
                    }
                    Err(error) => this.memory_error = Some(error.message()),
                }
            },
        );
    }

    pub(super) fn rebuild_memory(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.memory_busy {
            return;
        }
        self.memory_busy = true;
        self.memory_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.rebuild_memory_index(&project),
            |this, result, cx| {
                this.memory_busy = false;
                match result {
                    Ok(index) => {
                        if let Some(response) = this.memory.value.as_mut() {
                            response.index = index;
                        }
                        this.load_memory(cx);
                    }
                    Err(error) => this.memory_error = Some(error.to_string()),
                }
            },
        );
    }
}

impl PlanningScreen {
    pub(super) fn render_memory(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = now_seconds();
        let base = theme().base;
        let mut body = tab_body("planning-memory")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head("Project memory", None))
                    .when_some(self.memory.value.as_ref(), |el, response| {
                        el.child(Count::new(response.total.max(0) as usize))
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("memory-rebuild", "Rebuild index")
                            .pending(self.memory_busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.rebuild_memory(cx)
                            })),
                    ),
            )
            .child(hint(
                "Durable, project-scoped claims the PM writes when a session settles something. Only relevant claims are recalled into a turn or run. Search is local and spends no model tokens.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.memory_query.clone()))
                    .child(
                        Button::new("memory-search", "Search").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.load_memory(cx),
                        )),
                    )
                    .child(
                        Segmented::new("memory-status")
                            .items(MEMORY_FILTERS.iter().map(|(label, _)| *label))
                            .selected(self.memory_status)
                            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                                this.memory_status = *ix;
                                this.load_memory(cx);
                            })),
                    ),
            );

        if self.memory_stale {
            body =
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(hint("Memory changed since this result was read."))
                        .child(Button::new("memory-refresh", "Refresh").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.load_memory(cx)),
                        )),
                );
        }

        if let Some(error) = &self.memory.error {
            body = body.child(Banner::error(format!(
                "Could not load project memory: {error}"
            )));
        }
        if let Some(error) = &self.memory_error {
            body = body.child(Banner::error(error.clone()));
        }

        let Some(response) = &self.memory.value else {
            return body
                .child(note(match &self.memory.error {
                    Some(error) => format!("Could not load project memory: {error}"),
                    None => "Loading project memory…".to_owned(),
                }))
                .into_any_element();
        };

        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(hint(index_label(&response.index)))
                .when(response.index.embedding.status != "ready", |el| {
                    el.child(hint(embedding_hint(&response.index.embedding.reason)))
                })
                .when(response.index.status == "unavailable", |el| {
                    el.child(Button::new("memory-retry-index", "Retry index").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.rebuild_memory(cx)),
                    ))
                }),
        );

        if response.items.is_empty() {
            body = body.child(note(empty_message(&response.state, &response.query)));
        } else {
            body = body.children(response.items.iter().map(|memory| {
                let id = memory.id.clone();
                let correct_id = id.clone();
                let forget_id = id.clone();
                let revision = memory.revision;
                let can_correct = memory.owner_project_id == memory.project_id;
                let can_forget = can_correct && memory.is_active();
                card()
                    .flex_none()
                    .child(
                        row()
                            .child(title(memory.heading()))
                            .child(Pill::new(
                                memory.status.clone(),
                                match memory.status.as_str() {
                                    "superseded" => "Superseded",
                                    "retired" => "Retired",
                                    _ => "Active",
                                },
                            ))
                            .child(Tag::new(format!("v{}", memory.revision)))
                            .when(memory.shared, |el| el.child(Tag::new("Shared")))
                            .child(div().flex_1())
                            .child(hint(memory.citation.clone())),
                    )
                    .child(cards::dim(memory.statement.clone()))
                    .child(hint(origin_line(memory)))
                    .child(hint(match_line(memory)))
                    .when(!memory.tags.is_empty(), |el| {
                        el.child(
                            row().children(memory.tags.iter().map(|tag| Tag::new(tag.clone()))),
                        )
                    })
                    .when(memory.shared, |el| {
                        el.child(hint(format!(
                            "Shared from {} by explicit action; corrections stay with the owner.",
                            memory
                                .shared_from_project_id
                                .as_deref()
                                .unwrap_or("another project")
                        )))
                    })
                    .when_some(memory.supersedes_id.clone(), |el, supersedes| {
                        el.child(hint(format!(
                            "Supersedes {supersedes}; both versions stay in history."
                        )))
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                Button::new(
                                    SharedString::from(format!("memory-history-{id}")),
                                    "History",
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.open_memory(id.clone(), cx)
                                    },
                                )),
                            )
                            .when(can_correct, |el| {
                                el.child(
                                    Button::new(
                                        SharedString::from(format!("memory-correct-{correct_id}")),
                                        "Correct",
                                    )
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.open_memory(correct_id.clone(), cx)
                                        },
                                    )),
                                )
                            })
                            .when(can_forget, |el| {
                                el.child(
                                    Button::new(
                                        SharedString::from(format!("memory-forget-{forget_id}")),
                                        "Forget",
                                    )
                                    .pending(self.memory_busy)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.forget_memory(forget_id.clone(), revision, cx)
                                        },
                                    )),
                                )
                            }),
                    )
                    .into_any_element()
            }));
        }

        if let Some(detail) = &self.memory_detail.value {
            let versions: Vec<AnyElement> = detail
                .versions
                .iter()
                .map(|version| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .py(px(4.))
                        .border_b_1()
                        .border_color(color(base.line_soft))
                        .child(
                            row()
                                .child(title(format!("v{}", version.revision)))
                                .child(Tag::new(version.status.clone()))
                                .child(hint(format!(
                                    "{} · {}",
                                    version.corrected_by,
                                    relative_time(&version.created_at, now)
                                ))),
                        )
                        .child(cards::dim(version.statement.clone()))
                        .when(!version.correction_reason.is_empty(), |el| {
                            el.child(hint(format!("Reason: {}", version.correction_reason)))
                        })
                        .into_any_element()
                })
                .collect();
            let shares: Vec<AnyElement> = detail
                .shares
                .iter()
                .map(|share| {
                    hint(format!(
                        "Shared to {} by {} · {}",
                        share.to_project_id,
                        share.shared_by,
                        relative_time(&share.created_at, now)
                    ))
                    .into_any_element()
                })
                .collect();
            let can_correct = detail.memory.owner_project_id == detail.memory.project_id;
            body = body.child(
                card()
                    .flex_none()
                    .child(
                        row()
                            .child(section_head(
                                format!("Memory history · {}", detail.memory.id),
                                None,
                            ))
                            .child(div().flex_1())
                            .child(hint(detail.memory.provenance())),
                    )
                    .child(cards::dim(detail.memory.statement.clone()))
                    .children(versions)
                    .when(can_correct, |el| {
                        el.child(hint(
                            "A correction creates a new version and keeps the old one. Forgetting removes it from recall without deleting history.",
                        ))
                        .child(self.memory_correction.clone())
                        .child(self.memory_reason.clone())
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    Button::new("memory-save", "Save correction")
                                        .primary()
                                        .pending(self.memory_busy)
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.correct_memory(cx)
                                        })),
                                )
                                .when(detail.memory.is_active(), |el| {
                                    let id = detail.memory.id.clone();
                                    let revision = detail.memory.revision;
                                    el.child(
                                        Button::new("memory-forget", "Forget")
                                            .pending(self.memory_busy)
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, _, cx| {
                                                    this.forget_memory(id.clone(), revision, cx)
                                                },
                                            )),
                                    )
                                }),
                        )
                    })
                    .when(can_correct && detail.memory.status != "retired", |el| {
                        el.child(hint(
                            "Share beyond this project is explicit. The other project can read and cite it; only the owner can correct it.",
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(div().flex_1().min_w_0().child(self.memory_share.clone()))
                                .child(
                                    Button::new("memory-share", "Share")
                                        .pending(self.memory_busy)
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.share_memory(cx)
                                        })),
                                ),
                        )
                    })
                    .children(shares),
            );
        } else if self.memory_detail.loading {
            body = body.child(hint("Loading memory history…"));
        } else if let Some(error) = &self.memory_detail.error {
            body = body.child(Banner::error(format!(
                "Could not load memory history: {error}"
            )));
        }

        body = body.child(section_head(
            "Worker starting context",
            Some("Captured at run start; immutable"),
        ));
        if self.memory_contexts.is_empty() {
            body = body.child(hint(
                "No worker starting-context snapshot yet. Start a worker on this project to record one.",
            ));
        } else {
            body = body.children(self.memory_contexts.iter().map(|context| {
                let items: Vec<AnyElement> = context
                    .selection
                    .items
                    .iter()
                    .map(|memory| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(hint(memory.citation.clone()))
                            .child(cards::dim(memory.statement.clone()))
                            .into_any_element()
                    })
                    .collect();
                card()
                    .flex_none()
                    .child(
                        row()
                            .child(title(format!(
                                "Run {}",
                                context.run_id.chars().take(12).collect::<String>()
                            )))
                            .child(div().flex_1())
                            .child(hint(relative_time(&context.created_at, now))),
                    )
                    .when(items.is_empty(), |el| {
                        el.child(hint("No project memory was selected for this run."))
                    })
                    .children(items)
                    .child(hint(
                        "This snapshot is the exact cited set the worker started with; later corrections do not rewrite it.",
                    ))
                    .into_any_element()
            }));
        }

        body.into_any_element()
    }
}
