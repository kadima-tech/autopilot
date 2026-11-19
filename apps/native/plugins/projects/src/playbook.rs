//! The project's playbook on the Repositories tab: how to run, build, test
//! and screenshot the project, and its rules, edited in place and saved with
//! `project.update`. The wording, the payload and the agent marks are
//! `autopilot_shared::projects::playbook`.

use autopilot_kit::panel::{panel, prose};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_kit::WriteStatus;
use autopilot_shared::api::{run_command, ApiClient, Project};
use autopilot_shared::present::{now_seconds, relative_time};
use autopilot_shared::projects::playbook::{self as rules, ENTRIES};
use autopilot_ui::{hint_text, Banner, Button, Field, TextInput};
use gpui::{div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, Render, Subscription, Window};
use serde_json::{Map, Value};

const MAX_COMMAND: usize = 2_000;
const MAX_PROSE: usize = 20_000;

pub struct PlaybookEditor {
    client: ApiClient,
    project_id: String,
    /// The configuration the fields were last filled from.
    configuration: Map<String, Value>,
    /// One field per [`ENTRIES`] entry.
    fields: Vec<Entity<TextInput>>,
    status: WriteStatus,
    _typing: Vec<Subscription>,
}

impl EventEmitter<ScreenEvent> for PlaybookEditor {}

impl PlaybookEditor {
    pub fn new(client: ApiClient, project: &Project, cx: &mut Context<Self>) -> Self {
        let fields: Vec<Entity<TextInput>> = ENTRIES
            .iter()
            .map(|entry| {
                cx.new(|cx| {
                    let input = TextInput::new(rules::UNSET, cx);
                    if entry.prose {
                        input.multiline(12).min_rows(3).max_len(MAX_PROSE)
                    } else {
                        input.max_len(MAX_COMMAND)
                    }
                })
            })
            .collect();
        let typing = fields.iter().map(|field| cx.observe(field, |_, _, cx| cx.notify())).collect();
        let mut editor = Self {
            client,
            project_id: project.id.clone(),
            configuration: Map::new(),
            fields,
            status: WriteStatus::default(),
            _typing: typing,
        };
        editor.fill(&project.configuration, cx);
        editor
    }

    fn fill(&mut self, configuration: &Map<String, Value>, cx: &mut Context<Self>) {
        self.configuration = configuration.clone();
        for (entry, field) in ENTRIES.iter().zip(&self.fields) {
            let text = rules::text(configuration, entry.field);
            field.update(cx, |field, cx| field.set_text(text, cx));
        }
    }

    fn drafts(&self, cx: &Context<Self>) -> Vec<String> {
        self.fields.iter().map(|field| field.read(cx).text().to_owned()).collect()
    }

    /// The project as the screen now has it. A playbook that changed
    /// elsewhere (an agent recorded an entry) replaces the fields unless the
    /// user has unsaved edits in them.
    pub fn set_project(&mut self, project: &Project, cx: &mut Context<Self>) {
        if project.configuration.get("playbook") == self.configuration.get("playbook") {
            self.configuration = project.configuration.clone();
            return;
        }
        if rules::dirty(&self.configuration, &self.drafts(cx)) {
            return;
        }
        self.fill(&project.configuration, cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let drafts = self.drafts(cx);
        let payload = rules::save_payload(&self.project_id, &self.configuration, &drafts);
        let saved = payload.get("configuration").and_then(Value::as_object).cloned().unwrap_or_default();
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(run_command(&client, "project.update", payload, rules::SAVE_FAILED)),
            move |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(_)) => {
                        this.configuration = saved;
                        this.status.note = Some(rules::SAVED.to_owned());
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.panel_message("the playbook")),
                }
            },
        );
    }
}

impl Render for PlaybookEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drafts = self.drafts(cx);
        let problem = rules::problem(&drafts);
        let dirty = rules::dirty(&self.configuration, &drafts);
        let now = now_seconds();
        let entries = ENTRIES.iter().zip(&self.fields).map(|(entry, field)| {
            // The mark describes the stored entry, so it goes once the field is edited.
            let unchanged = field.read(cx).text().trim() == rules::text(&self.configuration, entry.field);
            let recorded = rules::recorded(&self.configuration, entry.field).filter(|_| unchanged);
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(Field::new(entry.label, field.clone()).hint(entry.hint))
                .children(recorded.map(|mark| hint_text(rules::recorded_line(&mark, &relative_time(&mark.at, now)))))
        });
        panel(rules::TITLE, None, Vec::new())
            .child(prose(rules::INTRO))
            .children(self.status.banners())
            .child(div().flex().flex_col().gap(px(12.)).children(entries))
            .children(problem.map(Banner::error))
            .child(
                div().flex().child(
                    Button::new("project-playbook-save", rules::SAVE)
                        .primary()
                        .disabled(self.status.busy || !dirty || problem.is_some())
                        .pending(self.status.busy)
                        .pending_label("Saving…")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
                ),
            )
    }
}
