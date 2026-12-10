use autopilot_kit::permissions::{matrix, Editing};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::ApiClient;
use autopilot_shared::workstream_permissions::{default_toggled, kinds, toggled, WorkstreamPermissions, EDIT_HINT, SAVED};
use autopilot_ui::events::ClickHandler;
use autopilot_ui::{hint_text, section_title, Banner, EmptyNote};
use gpui::{div, prelude::*, px, AnyElement, Context, EventEmitter, Window};
use std::rc::Rc;

pub struct PermissionsPanel {
    client: ApiClient,
    settings: WorkstreamPermissions,
    loaded: bool,
    busy: bool,
    error: Option<String>,
    note: Option<String>,
}

impl EventEmitter<ScreenEvent> for PermissionsPanel {}

impl PermissionsPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let mut panel = Self { client, settings: WorkstreamPermissions::new(), loaded: false, busy: false, error: None, note: None };
        panel.refresh(cx);
        panel
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        screen::fetch(
            &self.client,
            cx,
            |client| client.workstream_permissions(),
            |this, result, _| match result {
                Ok(settings) => {
                    this.settings = settings;
                    this.loaded = true;
                    this.error = None;
                }
                Err(error) => this.error = Some(error.message()),
            },
        );
    }

    fn save(&mut self, next: WorkstreamPermissions, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.note = None;
        let previous = std::mem::replace(&mut self.settings, next.clone());
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(client.save_workstream_permissions(&next)),
            move |this, result, _| {
                this.busy = false;
                match result.map_err(|error| error.message()).and_then(|saved| saved) {
                    Ok(()) => {
                        this.error = None;
                        this.note = Some(SAVED.to_owned());
                    }
                    Err(error) => {
                        this.settings = previous;
                        this.error = Some(error);
                    }
                }
            },
        );
        cx.notify();
    }
}

impl Render for PermissionsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let toggle = {
            let this = this.clone();
            move |kind| {
                let this = this.clone();
                move |area, access| -> ClickHandler {
                    let this = this.clone();
                    Rc::new(move |_, _, cx| {
                        this.update(cx, |panel, cx| {
                            let next = toggled(&panel.settings, kind, area, access);
                            panel.save(next, cx);
                        })
                    })
                }
            }
        };
        let switch = {
            let this = this.clone();
            move |kind| {
                let this = this.clone();
                move || -> ClickHandler {
                    let this = this.clone();
                    Rc::new(move |_, _, cx| {
                        this.update(cx, |panel, cx| {
                            let next = default_toggled(&panel.settings, kind);
                            panel.save(next, cx);
                        })
                    })
                }
            }
        };
        let body: Vec<AnyElement> = if self.loaded {
            kinds()
                .iter()
                .map(|&kind| {
                    let toggle = toggle(kind);
                    let switch = switch(kind);
                    matrix(kind, &self.settings, Some(Editing { toggle: &toggle, switch_default: &switch }))
                })
                .collect()
        } else if let Some(error) = self.error.clone() {
            vec![Banner::error(format!("Could not load the workstream permissions: {error}")).into_any_element()]
        } else {
            vec![EmptyNote::new("Reading workstream permissions…").into_any_element()]
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(section_title("Workstream permissions"))
            .child(hint_text(EDIT_HINT))
            .children(self.note.clone().map(Banner::neutral))
            .children(self.error.clone().filter(|_| self.loaded).map(Banner::error))
            .children(body)
    }
}
