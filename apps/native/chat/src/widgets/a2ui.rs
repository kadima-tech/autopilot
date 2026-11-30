//! A2UI surfaces inside an agent's answer (see `autopilot_shared::chat::a2ui`).
//!
//! The [`A2uiStore`] keeps one protocol [`Session`] per chat, fed from the
//! transcript, and one [`SurfaceView`] per surface. A view draws the resolved
//! component tree with the app's own controls and does exactly two things
//! with the user's input: it writes it to the surface's data model (two-way
//! binding), and when a button's action is an event it hands the `action`
//! message to the chat's send path. Nothing here runs a command or calls an
//! endpoint.

use autopilot_shared::chat::a2ui::catalog::icon_glyph;
use autopilot_shared::chat::a2ui::data::Tokens;
use autopilot_shared::chat::a2ui::functions::Effect;
use autopilot_shared::chat::a2ui::inputs;
use autopilot_shared::chat::a2ui::surface::{IconName, Input, Kind, Node};
use autopilot_shared::chat::a2ui::{transport, Entry, Session};
use autopilot_ui::markdown::{self, LinkHandler};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Checkbox, Chip, ChoiceBuilder, Dialog, Field, TextInput, Tabs};
use gpui::{
    canvas, div, img, prelude::*, px, AnyElement, App, Bounds, ClickEvent, Context, Entity,
    FontWeight, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels,
    SharedString, Window,
};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Send text as the user's message.
pub type Reply = Rc<dyn Fn(String, &mut Window, &mut App)>;

type Flush = Rc<dyn Fn(&mut App)>;

#[derive(Default)]
struct Inner {
    session: Session,
    views: HashMap<String, Entity<SurfaceView>>,
    /// Asks the chat to send what the renderer owes the agent.
    flush: Option<Flush>,
}

/// The A2UI state of one chat.
#[derive(Clone, Default)]
pub struct A2uiStore(Rc<RefCell<Inner>>);

impl A2uiStore {
    /// Apply the messages of the agent entries not yet applied, and tell the
    /// views of the surfaces they changed.
    pub fn sync<'a>(&self, entries: impl IntoIterator<Item = Entry<'a>>, cx: &mut App) {
        let changed = self.0.borrow_mut().session.sync(entries);
        let views: Vec<_> = {
            let inner = self.0.borrow();
            changed.iter().filter_map(|id| inner.views.get(id).cloned()).collect()
        };
        for view in views {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// How the chat sends what the renderer owes the agent.
    pub fn on_owed(&self, flush: impl Fn(&mut App) + 'static) {
        self.0.borrow_mut().flush = Some(Rc::new(flush));
    }

    /// The text of one message carrying what the agent is owed (errors and
    /// function responses) whose entry `keep` accepts, if there is any.
    pub fn owed(&self, keep: impl Fn(&str) -> bool) -> Option<String> {
        let mut inner = self.0.borrow_mut();
        let messages = inner.session.drain_outbound(keep);
        (!messages.is_empty())
            .then(|| transport::outbound("", &messages, inner.session.data_model_metadata().as_ref()))
    }

    /// `a2uiRendererDataModel` for the surfaces that ask to be sent, to
    /// attach to a message the user types.
    pub fn data_model_metadata(&self) -> Option<Value> {
        self.0.borrow().session.data_model_metadata()
    }

    /// The view of surface `id`, made on first use.
    pub fn view(&self, id: &str, reply: &Reply, links: &LinkHandler, cx: &mut App) -> Entity<SurfaceView> {
        if let Some(view) = self.0.borrow().views.get(id) {
            return view.clone();
        }
        let view = cx.new(|_| SurfaceView::new(id, self.clone(), reply.clone(), links.clone()));
        self.0.borrow_mut().views.insert(id.to_owned(), view.clone());
        view
    }

    fn request_flush(&self, cx: &mut App) {
        let flush = {
            let inner = self.0.borrow();
            inner.session.has_outbound().then(|| inner.flush.clone()).flatten()
        };
        if let Some(flush) = flush {
            cx.defer(move |cx| flush(cx));
        }
    }
}

/// One surface, drawn.
pub struct SurfaceView {
    id: String,
    store: A2uiStore,
    reply: Reply,
    links: LinkHandler,
    /// Text inputs by node key, and the text last in step with the model.
    inputs: HashMap<String, Entity<TextInput>>,
    in_step: HashMap<String, String>,
    /// Where each input writes, refreshed every draw.
    bindings: Rc<RefCell<HashMap<String, Tokens>>>,
    tabs: HashMap<String, usize>,
    open_modals: HashSet<String>,
    filters: HashMap<String, Entity<TextInput>>,
    tracks: HashMap<String, Rc<Cell<Bounds<Pixels>>>>,
    /// Why typed date-and-time text is not written, by node key.
    typing_problems: HashMap<String, String>,
}

impl SurfaceView {
    fn new(id: &str, store: A2uiStore, reply: Reply, links: LinkHandler) -> Self {
        Self {
            id: id.to_owned(),
            store,
            reply,
            links,
            inputs: HashMap::new(),
            in_step: HashMap::new(),
            bindings: Rc::default(),
            tabs: HashMap::new(),
            open_modals: HashSet::new(),
            filters: HashMap::new(),
            tracks: HashMap::new(),
            typing_problems: HashMap::new(),
        }
    }

    /// Write the user's edit to the data model.
    fn write(&self, tokens: &Tokens, value: Value, cx: &mut Context<Self>) {
        if let Some(surface) = self.store.0.borrow_mut().session.surface_mut(&self.id) {
            surface.write(tokens, value);
        }
        cx.notify();
    }

    fn activate(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let activation = {
            let inner = self.store.0.borrow();
            let Some(surface) = inner.session.surface(&self.id) else {
                return;
            };
            surface.activate(&node.id, &node.scope, &node.indices, millis)
        };
        for effect in &activation.effects {
            match effect {
                Effect::OpenUrl(url) => self.links.open_url(url, cx),
            }
        }
        if !activation.errors.is_empty() {
            self.store.0.borrow_mut().session.report_eval(&self.id, &activation.errors);
            self.store.request_flush(cx);
        }
        if let Some(message) = activation.message {
            let metadata = self.store.data_model_metadata();
            (self.reply)(transport::outbound("", &[message], metadata.as_ref()), window, cx);
        }
        cx.notify();
    }

    /// A text field for `node`, kept in step with its bound value: typing
    /// writes the model, and a change from the agent replaces the text.
    fn text_input(
        &mut self,
        key: &str,
        value: &str,
        placeholder: &str,
        input: &Input,
        shape: fn(TextInput) -> TextInput,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        if let Some(binding) = &input.binding {
            self.bindings.borrow_mut().insert(key.to_owned(), binding.clone());
        } else {
            self.bindings.borrow_mut().remove(key);
        }
        let entity = match self.inputs.get(key) {
            Some(entity) => entity.clone(),
            None => {
                let placeholder = placeholder.to_owned();
                let entity = cx.new(|cx| shape(TextInput::new(placeholder, cx)));
                let owned = key.to_owned();
                cx.observe(&entity, move |this, entity, cx| this.typed(&owned, entity, cx)).detach();
                self.inputs.insert(key.to_owned(), entity.clone());
                entity
            }
        };
        if self.in_step.get(key).map(String::as_str) != Some(value) {
            self.in_step.insert(key.to_owned(), value.to_owned());
            if entity.read(cx).text() != value {
                entity.update(cx, |input, cx| input.set_text(value.to_owned(), cx));
            }
        }
        entity
    }

    fn typed(&mut self, key: &str, entity: Entity<TextInput>, cx: &mut Context<Self>) {
        let typed = entity.read(cx).text().to_owned();
        if self.in_step.get(key) == Some(&typed) {
            return;
        }
        let Some(binding) = self.bindings.borrow().get(key).cloned() else {
            return;
        };
        if key.starts_with("dt:") {
            // Written once it is a valid ISO 8601 value (see `date_time`).
            return;
        }
        self.in_step.insert(key.to_owned(), typed.clone());
        self.write(&binding, Value::String(typed), cx);
    }

    // ---- drawing ------------------------------------------------------------

    fn draw(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if node.accessibility.hidden {
            return div().into_any_element();
        }
        let key = node.key.clone();
        let base = theme().base;
        match &node.kind {
            Kind::Missing => div().into_any_element(),
            Kind::Text { text: body, caption } => {
                let paragraphs = markdown::render(body, &format!("a2ui-{}-{key}", self.id), &self.links);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(*caption, |el| el.text_size(text::small()).text_color(color(base.dim)).italic())
                    .children(paragraphs)
                    .into_any_element()
            }
            Kind::Icon(name) => {
                let glyph = match name {
                    IconName::Named(name) => icon_glyph(name),
                    IconName::Svg(_) => "◇",
                };
                div().text_size(px(18.)).child(glyph).into_any_element()
            }
            Kind::Image { url, description, fit, variant } => image(&key, url.as_deref(), description, fit, variant),
            Kind::Video { url, poster } => media_row("▶", "Video", url.as_deref(), poster.as_deref(), &key, &self.links),
            Kind::Audio { url, description } => {
                let title = if description.is_empty() { "Audio" } else { description };
                media_row("♪", title, url.as_deref(), None, &key, &self.links)
            }
            Kind::Row { children, justify, align } => {
                let kids = self.children(children, window, cx);
                let el = div().w_full().min_w_0().flex().flex_row().gap(px(8.)).children(kids);
                aligned(el, justify, align).into_any_element()
            }
            Kind::Column { children, justify, align } => {
                let kids = self.children(children, window, cx);
                let el = div().w_full().min_w_0().flex().flex_col().gap(px(6.)).children(kids);
                aligned(el, justify, align).into_any_element()
            }
            Kind::List { children, vertical, align } => {
                let kids = self.children(children, window, cx);
                let el = div()
                    .id(SharedString::from(format!("a2ui-list-{}-{key}", self.id)))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .gap(px(8.))
                    .children(kids);
                if *vertical {
                    aligned(el.flex_col(), "start", align).into_any_element()
                } else {
                    aligned(el.flex_row().overflow_x_scroll(), "start", align).into_any_element()
                }
            }
            Kind::Card(child) => {
                let inner = self.draw(child, window, cx);
                div()
                    .w_full()
                    .min_w_0()
                    .p(px(12.))
                    .rounded(theme().radius())
                    .border_1()
                    .border_color(color(base.line))
                    .child(inner)
                    .into_any_element()
            }
            Kind::Tabs(tabs) => {
                let selected = self.tabs.get(&key).copied().unwrap_or(0).min(tabs.len().saturating_sub(1));
                let titles: Vec<SharedString> = tabs.iter().map(|(title, _)| title.clone().into()).collect();
                let owned = key.clone();
                let strip = Tabs::new(SharedString::from(format!("a2ui-tabs-{}-{key}", self.id)))
                    .items(titles)
                    .selected(selected)
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        this.tabs.insert(owned.clone(), *ix);
                        cx.notify();
                    }));
                let body = tabs.get(selected).map(|(_, child)| self.draw(child, window, cx));
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(strip)
                    .children(body)
                    .into_any_element()
            }
            Kind::Modal { trigger, content } => {
                let open = self.open_modals.contains(&key);
                let trigger = self.draw(trigger, window, cx);
                let (open_key, close_key) = (key.clone(), key.clone());
                let opener = div()
                    .id(SharedString::from(format!("a2ui-modal-{}-{key}", self.id)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_modals.insert(open_key.clone());
                        cx.notify();
                    }))
                    .child(div().id("a2ui-trigger").child(trigger));
                let dialog = open.then(|| {
                    let body = self.draw(content, window, cx);
                    Dialog::new(SharedString::from(format!("a2ui-dialog-{}-{key}", self.id)), "")
                        .width(520.)
                        .on_close(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.open_modals.remove(&close_key);
                            cx.notify();
                        }))
                        .child(body)
                });
                div().child(opener).children(dialog).into_any_element()
            }
            Kind::Divider { vertical } => {
                let line = div().bg(color(base.line));
                if *vertical {
                    line.w(px(1.)).h_full().min_h(px(16.)).into_any_element()
                } else {
                    line.h(px(1.)).w_full().into_any_element()
                }
            }
            Kind::Button { child, variant, enabled, problems } => {
                let label = button_label(child);
                let node = node.clone();
                let id = SharedString::from(format!("a2ui-button-{}-{key}", self.id));
                let click = cx.listener(move |this, _: &ClickEvent, window, cx| this.activate(&node, window, cx));
                let button: AnyElement = if variant == "borderless" {
                    div()
                        .id(id)
                        .when(*enabled, |el| el.cursor_pointer().on_click(click))
                        .text_color(color(if *enabled { base.accent } else { base.faint }))
                        .child(label)
                        .into_any_element()
                } else {
                    let button = Button::new(id, label).disabled(!enabled).on_click(click);
                    (if variant == "primary" { button.primary() } else { button }).into_any_element()
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().flex().child(button))
                    .children((!enabled).then(|| problem_lines(problems)))
                    .into_any_element()
            }
            Kind::TextField { label, value, placeholder, variant, input } => {
                let shape: fn(TextInput) -> TextInput = match variant.as_str() {
                    "longText" => |input| input.multiline(6).min_rows(3),
                    "obscured" => |input| input.secret(),
                    _ => |input| input,
                };
                let entity = self.text_input(&key, value, placeholder, input, shape, cx);
                field(label, entity.into_any_element(), &input.problems, input.binding.is_none())
            }
            Kind::CheckBox { label, checked, input } => {
                let binding = input.binding.clone();
                let weak = cx.entity().downgrade();
                let toggle = Checkbox::new(SharedString::from(format!("a2ui-check-{}-{key}", self.id)), label.clone())
                    .checked(*checked)
                    .disabled(binding.is_none())
                    .on_toggle(move |on, _, cx| {
                        if let Some(binding) = &binding {
                            let _ = weak.update(cx, |this, cx| this.write(binding, Value::Bool(*on), cx));
                        }
                    });
                column(vec![toggle.into_any_element()], &input.problems)
            }
            Kind::ChoicePicker { label, multiple, options, selected, chips, filterable, input } => {
                self.choice_picker(node, label, *multiple, options, selected, *chips, *filterable, input, cx)
            }
            Kind::Slider { label, min, max, steps, value, input } => {
                self.slider(&key, label, *min, *max, *steps, *value, input, cx)
            }
            Kind::DateTime { label, value, date, time, min, max, input } => {
                self.date_time(&key, label, value, *date, *time, min, max, input, cx)
            }
        }
    }

    /// Children for a Row or List: one with a `weight` grows to share the
    /// space, the rest take the room their content needs.
    fn children(&mut self, nodes: &[Node], window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        nodes
            .iter()
            .map(|child| {
                let drawn = self.draw(child, window, cx);
                match child.weight {
                    Some(weight) if weight > 0.0 => div().flex_1().min_w_0().child(drawn).into_any_element(),
                    _ => div().flex_none().max_w_full().child(drawn).into_any_element(),
                }
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn choice_picker(
        &mut self,
        node: &Node,
        label: &str,
        multiple: bool,
        options: &[(String, String)],
        selected: &[String],
        chips: bool,
        filterable: bool,
        input: &Input,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let key = node.key.clone();
        let visible = if filterable {
            let filter = match self.filters.get(&key) {
                Some(filter) => filter.clone(),
                None => {
                    let filter = cx.new(|cx| TextInput::new("Filter", cx));
                    cx.observe(&filter, |_, _, cx| cx.notify()).detach();
                    self.filters.insert(key.clone(), filter.clone());
                    filter
                }
            };
            let query = filter.read(cx).text().to_owned();
            Some((filter, inputs::filter_options(options, &query)))
        } else {
            None
        };
        let shown: Vec<usize> = match &visible {
            Some((_, shown)) => shown.clone(),
            None => (0..options.len()).collect(),
        };
        let rows: Vec<AnyElement> = shown
            .into_iter()
            .map(|ix| {
                let (text_label, value) = &options[ix];
                let on = selected.contains(value);
                let binding = input.binding.clone();
                let (selected_now, value_now) = (selected.to_vec(), value.clone());
                let click = cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(binding) = &binding {
                        let next = inputs::toggle_choice(&selected_now, &value_now, multiple);
                        this.write(binding, json!(next), cx);
                    }
                });
                let id = SharedString::from(format!("a2ui-choice-{}-{key}-{ix}", self.id));
                if chips {
                    div()
                        .id(id)
                        .cursor_pointer()
                        .on_click(click)
                        .child(Chip::new(text_label.clone()).active(on))
                        .into_any_element()
                } else {
                    let mark = match (multiple, on) {
                        (true, true) => "☑",
                        (true, false) => "☐",
                        (false, true) => "◉",
                        (false, false) => "○",
                    };
                    div()
                        .id(id)
                        .flex()
                        .gap(px(8.))
                        .items_start()
                        .cursor_pointer()
                        .on_click(click)
                        .child(div().text_color(color(if on { base.accent } else { base.faint })).child(mark))
                        .child(div().text_color(color(base.text)).child(text_label.clone()))
                        .into_any_element()
                }
            })
            .collect();
        let list = div()
            .flex()
            .when(chips, |el| el.flex_row().flex_wrap().gap(px(6.)))
            .when(!chips, |el| el.flex_col().gap(px(6.)))
            .children(rows);
        let mut body = Vec::new();
        if let Some((filter, _)) = visible {
            body.push(filter.into_any_element());
        }
        body.push(list.into_any_element());
        let body = column(body, &input.problems);
        if label.is_empty() {
            body
        } else {
            Field::new(label.to_owned(), body).into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn slider(
        &mut self,
        key: &str,
        label: &str,
        min: f64,
        max: f64,
        steps: Option<i64>,
        value: f64,
        input: &Input,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let bounds = self.tracks.entry(key.to_owned()).or_default().clone();
        let fraction = inputs::slider_fraction(min, max, value);
        let set = {
            let (bounds, binding) = (bounds.clone(), input.binding.clone());
            move |this: &mut Self, x: Pixels, cx: &mut Context<Self>| {
                let Some(binding) = &binding else { return };
                let track = bounds.get();
                let width = f32::from(track.size.width);
                if width <= 0.0 {
                    return;
                }
                let at = f32::from(x - track.origin.x) as f64 / f64::from(width);
                this.write(binding, inputs::number_json(inputs::slider_value(min, max, steps, at)), cx);
            }
        };
        let (down, drag) = (set.clone(), set);
        let track = div()
            .id(SharedString::from(format!("a2ui-slider-{}-{key}", self.id)))
            .relative()
            .flex_1()
            .h(px(18.))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| down(this, event.position.x, cx)),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    drag(this, event.position.x, cx);
                }
            }))
            .child(
                canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(div().absolute().top(px(8.)).left_0().right_0().h(px(2.)).rounded(px(1.)).bg(color(base.line)))
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .left_0()
                    .h(px(2.))
                    .w(gpui::relative(fraction as f32))
                    .bg(color(base.accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(gpui::relative(fraction as f32))
                    .ml(px(-6.))
                    .size(px(12.))
                    .rounded(px(6.))
                    .bg(color(base.accent)),
            );
        let readout = div()
            .w(px(48.))
            .text_size(text::small())
            .text_color(color(base.dim))
            .child(inputs::number_json(value).to_string());
        let row = div().flex().items_center().gap(px(8.)).child(track).child(readout);
        let body = column(vec![row.into_any_element()], &input.problems);
        if label.is_empty() {
            body
        } else {
            Field::new(label.to_owned(), body).into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn date_time(
        &mut self,
        key: &str,
        label: &str,
        value: &str,
        date: bool,
        time: bool,
        min: &str,
        max: &str,
        input: &Input,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = format!("dt:{key}");
        let shown = inputs::datetime_display(value, date, time);
        let entity = self.text_input(&key, &shown, inputs::datetime_hint(date, time), input, |input| input, cx);
        // Typing is checked here rather than written as it goes: only a
        // complete, in-range value becomes the model's ISO 8601 string.
        let typed = entity.read(cx).text().to_owned();
        let mut problems = input.problems.clone();
        if typed != shown {
            match inputs::datetime_iso(&typed, date, time) {
                Ok(iso) if inputs::datetime_in_range(&iso, min, max) => {
                    self.typing_problems.remove(&key);
                    if let Some(binding) = input.binding.clone() {
                        self.in_step.insert(key.clone(), inputs::datetime_display(&iso, date, time));
                        let surface_key = self.id.clone();
                        if let Some(surface) = self.store.0.borrow_mut().session.surface_mut(&surface_key) {
                            surface.write(&binding, Value::String(iso));
                        }
                    }
                }
                Ok(_) => {
                    self.typing_problems.insert(key.clone(), "Outside the allowed range".into());
                }
                Err(why) => {
                    self.typing_problems.insert(key.clone(), why);
                }
            }
        } else {
            self.typing_problems.remove(&key);
        }
        problems.extend(self.typing_problems.get(&key).cloned());
        let label = if label.is_empty() { "Date and time" } else { label };
        field(label, entity.into_any_element(), &problems, input.binding.is_none())
    }
}

fn aligned<E: Styled>(el: E, justify: &str, align: &str) -> E {
    let el = match justify {
        "center" => el.justify_center(),
        "end" => el.justify_end(),
        "spaceBetween" => el.justify_between(),
        "spaceAround" | "spaceEvenly" => el.justify_around(),
        _ => el.justify_start(),
    };
    match align {
        "start" => el.items_start(),
        "center" => el.items_center(),
        "end" => el.items_end(),
        _ => el,
    }
}

/// A button's label: the text of its child, or a symbol for an icon.
fn button_label(child: &Node) -> String {
    match &child.kind {
        Kind::Text { text, .. } => text.clone(),
        Kind::Icon(IconName::Named(name)) => icon_glyph(name).to_owned(),
        Kind::Icon(IconName::Svg(_)) => "◇".to_owned(),
        Kind::Row { children, .. } | Kind::Column { children, .. } => children
            .iter()
            .map(button_label)
            .filter(|label| !label.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn problem_lines(problems: &[String]) -> AnyElement {
    let error = theme().error;
    div()
        .flex()
        .flex_col()
        .children(problems.iter().map(|problem| {
            div()
                .text_size(text::small())
                .text_color(color(error.fg))
                .child(problem.clone())
        }))
        .into_any_element()
}

fn column(mut body: Vec<AnyElement>, problems: &[String]) -> AnyElement {
    if !problems.is_empty() {
        body.push(problem_lines(problems));
    }
    div().flex().flex_col().gap(px(4.)).children(body).into_any_element()
}

fn field(label: &str, control: AnyElement, problems: &[String], read_only: bool) -> AnyElement {
    let hint = read_only.then_some("Not connected to a data path, so edits are not kept");
    let mut field = Field::new(label.to_owned(), column(vec![control], problems));
    if let Some(hint) = hint {
        field = field.hint(hint);
    }
    field.into_any_element()
}

fn image(key: &str, url: Option<&str>, description: &str, fit: &str, variant: &str) -> AnyElement {
    let base = theme().base;
    let (w, h) = match variant {
        "icon" => (24., 24.),
        "avatar" => (40., 40.),
        "smallFeature" => (100., 100.),
        "largeFeature" => (400., 280.),
        "header" => (600., 150.),
        _ => (300., 200.),
    };
    let fit = match fit {
        "contain" => ObjectFit::Contain,
        "cover" => ObjectFit::Cover,
        "none" => ObjectFit::None,
        "scaleDown" => ObjectFit::ScaleDown,
        _ => ObjectFit::Fill,
    };
    let frame = div()
        .flex_none()
        .w(px(w))
        .max_w_full()
        .h(px(h))
        .overflow_hidden()
        .rounded(if variant == "avatar" { px(h / 2.) } else { px(6.) })
        .bg(color(base.panel_2));
    match url {
        Some(url) => frame
            .child(img(url.to_owned()).object_fit(fit).size_full())
            .into_any_element(),
        None => frame
            .id(SharedString::from(format!("a2ui-image-{key}")))
            .flex()
            .items_center()
            .justify_center()
            .text_size(text::small())
            .text_color(color(base.faint))
            .child(if description.is_empty() { "Image".to_owned() } else { description.to_owned() })
            .into_any_element(),
    }
}

/// Video and audio: this toolkit has no media player, so the control names the
/// media and opens it in the system's player.
fn media_row(glyph: &str, title: &str, url: Option<&str>, poster: Option<&str>, key: &str, links: &LinkHandler) -> AnyElement {
    let base = theme().base;
    let _ = poster;
    let row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .py(px(10.))
        .rounded(theme().radius())
        .border_1()
        .border_color(color(base.line))
        .child(div().text_size(px(18.)).text_color(color(base.accent)).child(glyph.to_owned()))
        .child(div().flex_1().min_w_0().text_color(color(base.text)).child(title.to_owned()));
    match url {
        Some(url) => {
            let (links, url) = (links.clone(), url.to_owned());
            row.child(
                Button::new(SharedString::from(format!("a2ui-media-{key}")), "Open")
                    .on_click(move |_, _, cx| links.open_url(&url, cx)),
            )
            .into_any_element()
        }
        None => row.into_any_element(),
    }
}

impl Render for SurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let resolved = self
            .store
            .0
            .borrow()
            .session
            .surface(&self.id)
            .map(|surface| surface.resolve());
        let Some(resolved) = resolved else {
            // Deleted, or not (validly) created.
            return div().into_any_element();
        };
        if !resolved.errors.is_empty() {
            self.store.0.borrow_mut().session.report_eval(&self.id, &resolved.errors);
            self.store.request_flush(cx);
        }
        let Some(root) = resolved.root else {
            return div().into_any_element();
        };
        // The surface is already drawn as a card; a root Card would add a
        // second border inside it, so its child fills the surface instead.
        let body = match &root.kind {
            Kind::Card(child) => self.draw(child, window, cx),
            _ => self.draw(&root, window, cx),
        };
        let base = theme().base;
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .px(px(12.))
            .py(px(10.))
            .rounded(theme().radius())
            .bg(color(base.panel_2))
            .border_1()
            .border_color(color(base.line))
            .text_size(text::control())
            .font_weight(FontWeight::NORMAL)
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::chat::a2ui::BASIC_CATALOG_ID;
    use gpui::TestAppContext;

    fn entry_text() -> String {
        let create = json!({"version": "1.0", "createSurface": {"surfaceId": "s1", "catalogId": BASIC_CATALOG_ID,
            "components": [
              {"id": "root", "component": "Column", "children": ["f", "b"]},
              {"id": "f", "component": "TextField", "label": "Name", "value": {"@path": "/name"}},
              {"id": "bt", "component": "Text", "text": "Send"},
              {"id": "b", "component": "Button", "child": "bt", "variant": "primary",
               "action": {"event": {"name": "go", "userMessage": "Sent the name", "context": {"name": {"@path": "/name"}}}}}],
            "dataModel": {"name": ""}}});
        format!("```a2ui\n{}\n```\n", Value::Array(vec![create]))
    }

    /// Typing writes the model, and the button's action carries what was typed.
    #[gpui::test]
    fn typing_and_pressing_send_the_action(cx: &mut TestAppContext) {
        let sent = Rc::new(RefCell::new(Vec::<String>::new()));
        let log = sent.clone();
        let reply: Reply = Rc::new(move |text, _, _| log.borrow_mut().push(text));
        let store = A2uiStore::default();
        let text = entry_text();
        cx.update(|cx| store.sync([Entry { key: "a", text: &text }], cx));
        let links = LinkHandler::new(|_, _| {});
        let (view, cx) = cx.add_window_view(|_, _| SurfaceView::new("s1", store.clone(), reply, links));
        view.update_in(cx, |view, window, cx| {
            let _ = view.render(window, cx);
        });
        let input = view.update(cx, |view, _| view.inputs.get("f").cloned()).expect("the field is drawn");
        input.update(cx, |input, cx| input.set_text("Ada", cx));
        let node = {
            let inner = store.0.borrow();
            let root = inner.session.surface("s1").unwrap().resolve().root.unwrap();
            let Kind::Column { children, .. } = root.kind else { panic!() };
            assert!(matches!(&children[0].kind, Kind::TextField { value, .. } if value == "Ada"));
            children[1].clone()
        };
        view.update_in(cx, |view, window, cx| view.activate(&node, window, cx));
        let sent = sent.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(transport::visible_user_text(&sent[0]).as_deref(), Some("Sent the name"));
        let transport::Part::Block(block) = &transport::parts(&sent[0])[0] else { panic!() };
        let action = block.items[0].as_ref().unwrap();
        assert_eq!(action["action"]["context"], json!({"name": "Ada"}));
        assert_eq!(action["action"]["sourceComponentId"], "b");
    }
}
