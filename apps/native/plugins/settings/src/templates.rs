use autopilot_kit::screen::{self, section_head};
use autopilot_shared::api::{ApiClient, ApiResult};
use autopilot_shared::device_templates::{problem_line, template_line, DeviceTemplates, Driver, MadeTemplateView, TemplateForm};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, Dialog, Field, InputEvent, Panel, Select, Surface, Tag, TextInput};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, Focusable, FontWeight, SharedString, Subscription, Window};

const HINT: &str = "What a computer makes a container or virtual machine from when none of yours has what a run needs.";

struct Editing {
    form: TemplateForm,
    adding: bool,
}

pub struct TemplatesPanel {
    client: ApiClient,
    known: Option<DeviceTemplates>,
    editing: Option<Editing>,
    name: Entity<TextInput>,
    image: Entity<TextInput>,
    cpus: Entity<TextInput>,
    memory: Entity<TextInput>,
    facts: Entity<TextInput>,
    busy: bool,
    error: Option<String>,
    _inputs: Vec<Subscription>,
}

impl TemplatesPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let mut input = |placeholder: &'static str| cx.new(|cx| TextInput::new(placeholder, cx));
        let (name, image) = (input("Android"), input("registry.example.com/team/android:3"));
        let (cpus, memory) = (input("2"), input("4"));
        let facts = input("toolchain.java=21, net.vpn");
        let inputs = [&name, &image, &cpus, &memory, &facts].map(|input| {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Submit { .. }) {
                    this.save(cx);
                }
            })
        });
        let mut panel = Self { client, known: None, editing: None, name, image, cpus, memory, facts, busy: false, error: None, _inputs: inputs.into() };
        panel.read(cx);
        panel
    }

    pub fn read(&mut self, cx: &mut Context<Self>) {
        self.change(ApiClient::device_templates, cx);
    }

    fn change(&mut self, change: impl FnOnce(&ApiClient) -> ApiResult<DeviceTemplates> + Send + 'static, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.busy, true) {
            return;
        }
        self.error = None;
        screen::fetch(&self.client, cx, move |client| change(&client), |this: &mut Self, result, _| {
            this.busy = false;
            match result {
                Ok(known) => {
                    this.known = Some(known);
                    this.editing = None;
                }
                Err(error) => this.error = Some(error.message()),
            }
        });
    }

    fn edit(&mut self, form: TemplateForm, adding: bool, window: &mut Window, cx: &mut Context<Self>) {
        let fields = [(&self.name, &form.name), (&self.image, &form.image), (&self.cpus, &form.cpus), (&self.memory, &form.memory), (&self.facts, &form.facts)];
        for (input, text) in fields {
            input.update(cx, |input, cx| input.set_text(text.clone(), cx));
        }
        window.focus(&self.name.focus_handle(cx));
        self.editing = Some(Editing { form, adding });
        self.error = None;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.error = None;
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else { return };
        let read = |input: &Entity<TextInput>| input.read(cx).text().to_owned();
        let form = TemplateForm {
            project_id: editing.form.project_id.clone(),
            driver: editing.form.driver,
            name: read(&self.name),
            image: read(&self.image),
            cpus: read(&self.cpus),
            memory: read(&self.memory),
            facts: read(&self.facts),
        };
        match form.save() {
            Ok(save) => self.change(move |client| client.save_device_template(&save), cx),
            Err(problem) => self.error = Some(problem),
        }
        cx.notify();
    }

    fn row(&self, template: &MadeTemplateView, known: &DeviceTemplates, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let id = &template.id;
        let form = TemplateForm::of(template);
        let delete = known.can_delete(template).then(|| {
            let id = id.clone();
            Button::new(SharedString::from(format!("template-delete-{id}")), "Delete").disabled(self.busy).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let id = id.clone();
                this.change(move |client| client.delete_device_template(&id), cx)
            }))
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(text::small())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(template.words()))
                            .when(template.project_id.is_some(), |el| el.child(Tag::new("One project"))),
                    )
                    .child(div().text_color(color(base.dim)).child(template_line(template)))
                    .children(problem_line(template).map(|problem| div().text_color(color(base.amber)).child(problem))),
            )
            .child(
                Button::new(SharedString::from(format!("template-edit-{id}")), "Edit…")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.edit(form.clone(), false, window, cx))),
            )
            .children(delete)
            .into_any_element()
    }

    /// Rendered last in the screen, over everything.
    pub fn dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editing = self.editing.as_ref()?;
        let title = if editing.adding { "Add a device template" } else { "Edit the device template" };
        let engine = Select::new("template-engine")
            .options(Driver::ALL.map(|driver| format!("{} · {} {}", driver.label(), if driver.os() == "macos" { "macOS" } else { "Linux" }, driver.noun())))
            .selected(Some(editing.form.driver))
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(editing) = &mut this.editing {
                    editing.form.driver = *ix;
                }
                cx.notify();
            }));
        let size = div()
            .flex()
            .gap(px(12.))
            .child(div().flex_1().child(Field::new("Processors", self.cpus.clone())))
            .child(div().flex_1().child(Field::new("Memory in GB", self.memory.clone())));
        let dialog = Dialog::new("template-dialog", title)
            .width(560.)
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)))
            .child(Field::new("Name", self.name.clone()).hint("Saving under a name that exists replaces that template. Devices that exist stay as they are."))
            .child(Field::new("Made with", engine))
            .child(Field::new("Image", self.image.clone()).hint("autopilot-device is the Linux image each computer builds itself."))
            .child(size)
            .child(Field::new("What its devices have", self.facts.clone()).hint("Facts as key or key=value, separated by commas. Never a password or a token."))
            .children(self.error.clone().map(Banner::error))
            .footer(Button::new("template-cancel", "Cancel").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))))
            .footer(Button::new("template-save", "Save").primary().pending(self.busy).pending_label("Saving…").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))));
        Some(dialog.into_any_element())
    }
}

impl Render for TemplatesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let known = self.known.clone();
        let add = Button::new("template-add", "Add template…").on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.edit(TemplateForm::default(), true, window, cx)));
        let error = self.error.clone().filter(|_| self.editing.is_none());
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().items_center().gap(px(8.)).child(section_head("Device templates", None)).child(div().flex_1()).child(add))
            .child(hint_text(HINT))
            .children(error.map(Banner::error))
            .children(known.filter(|known| !known.templates.is_empty()).map(|known| {
                let rows: Vec<AnyElement> = known.templates.iter().map(|template| self.row(template, &known, cx)).collect();
                Panel::new().surface(Surface::Raised).p(px(14.)).gap(px(10.)).children(rows)
            }))
    }
}
