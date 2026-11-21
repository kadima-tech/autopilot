//! A frame's sheet: the screen it stands for, drawn at any scale. The canvas
//! draws it zoomed, the full-screen room at a reading size and Play large,
//! all from this one function. Design applies the room's styling, Wireframe
//! strips it back for flow review; both keep the same elements.

use super::model::{Frame, Layer, Representation};
use autopilot_shared::design::preview::preview_document;
use autopilot_ui::images::{picture_element, Picture};
use autopilot_ui::theme::color;
use autopilot_ui::web_preview::{self, web_preview};
use gpui::{div, prelude::*, px, AnyElement, Div, FontWeight, SharedString, Stateful};

/// The sheets are the product being designed, not the app's chrome, so they
/// keep their own paper colours (as Design's previews keep `PAPER`).
pub mod palette {
    pub struct Sheet {
        pub paper: u32,
        pub ink: u32,
        pub edge: u32,
        pub action: u32,
        pub action_ink: u32,
        pub action_edge: u32,
        pub radius: f32,
    }

    pub const DESIGN: Sheet = Sheet {
        paper: 0xf4f6fd,
        ink: 0x182640,
        edge: 0xc6d1e6,
        action: 0x263b70,
        action_ink: 0xffffff,
        action_edge: 0x263b70,
        radius: 7.,
    };
    /// A second direction, or a frame with a local style override.
    pub const ALTERNATIVE: Sheet = Sheet {
        paper: 0xfbf5ee,
        ink: 0x392e2a,
        edge: 0xd9c6b7,
        action: 0x854c38,
        action_ink: 0xffffff,
        action_edge: 0x854c38,
        radius: 7.,
    };
    pub const WIREFRAME: Sheet = Sheet {
        paper: 0xe7e8ea,
        ink: 0x22262b,
        edge: 0xa2a6aa,
        action: 0xd8dadd,
        action_ink: 0x202329,
        action_edge: 0x747982,
        radius: 2.,
    };
    /// The selection ring and a picked element's dashed outline.
    pub const SELECTED: u32 = 0x86abff;
    pub const PICKED: u32 = 0x406acc;
}

/// What a click on a sheet's elements does.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// On the canvas: select the frame and the element.
    Edit,
    /// In the full-screen room: return to the frame on the canvas.
    Focus,
    /// Playing: the action follows its link.
    Play,
}

pub struct SheetSpec<'a> {
    pub frame: &'a Frame,
    pub repr: Representation,
    pub alternative: bool,
    /// Screen points per world point.
    pub scale: f32,
    pub width: f32,
    pub height: f32,
    pub mode: Mode,
    /// The element picked in the inspector, outlined in Edit mode.
    pub picked: Option<Layer>,
    pub picture: Option<&'a Picture>,
    /// An id unique to where the sheet is drawn.
    pub key: &'a str,
}

/// Where a click on a sheet element goes.
pub type OnElement = std::rc::Rc<dyn Fn(Layer, &mut gpui::Window, &mut gpui::App)>;

pub fn render(spec: SheetSpec, on_element: Option<OnElement>) -> Div {
    let SheetSpec {
        frame,
        repr,
        alternative,
        scale,
        width,
        height,
        mode,
        picked,
        picture,
        key,
    } = spec;
    let look = match repr {
        Representation::Wireframe => &palette::WIREFRAME,
        Representation::Design if alternative || frame.is_local() => &palette::ALTERNATIVE,
        Representation::Design => &palette::DESIGN,
    };
    let s = |value: f32| px(value * scale);
    let element = |layer: Layer, label: String, styled: Stateful<Div>| -> AnyElement {
        let mut el = styled.child(label);
        if mode == Mode::Edit && picked == Some(layer) {
            el = el
                .border_1()
                .border_dashed()
                .border_color(color(palette::PICKED));
        }
        if let Some(on_element) = on_element.clone() {
            el = el
                .cursor_pointer()
                .on_click(move |_, window, cx| on_element(layer, window, cx));
        }
        el.into_any_element()
    };
    let head = div()
        .flex()
        .items_center()
        .gap(s(6.))
        .text_size(s(9.))
        .font_weight(FontWeight::BOLD)
        .child(
            div()
                .size(s(14.))
                .rounded(s(4.))
                .flex()
                .items_center()
                .justify_center()
                .bg(color(look.action))
                .text_color(color(look.action_ink))
                .child("✳"),
        )
        .child(frame.name.clone());
    let heading = element(
        Layer::Heading,
        frame.heading.clone(),
        div()
            .id(SharedString::from(format!("{key}-heading")))
            .text_size(s(19.))
            .line_height(s(20.))
            .font_weight(FontWeight::EXTRA_BOLD),
    );
    let action = (!frame.action.is_empty()).then(|| {
        element(
            Layer::Action,
            frame.action.clone(),
            div()
                .id(SharedString::from(format!("{key}-action")))
                .mt_auto()
                .px(s(7.))
                .py(s(4.))
                .min_h(s(22.))
                .rounded(s(look.radius / 2.))
                .border_1()
                .border_color(color(look.action_edge))
                .bg(color(look.action))
                .text_color(color(look.action_ink))
                .text_size(s(10.))
                .max_w_full(),
        )
    });
    let body: AnyElement = match frame.kind.as_str() {
        "html"
            if !frame.html.is_empty()
                && web_preview::SUPPORTED
                && width * height > 0.
                && scale >= 0.55 =>
        {
            web_preview(
                SharedString::from(format!("{key}-html")),
                preview_document(&frame.html),
            )
            .flex_1()
            .min_h(s(40.))
            .into_any_element()
        }
        "html" => well(look, scale, "HTML page · open Full screen to view"),
        "image" => match picture {
            Some(picture @ Picture::Ready { .. }) => {
                picture_element(picture, width - 24. * scale, height * 0.55).into_any_element()
            }
            Some(Picture::Failed(reason)) => well(look, scale, reason),
            _ => well(look, scale, "Loading image…"),
        },
        _ => div()
            .text_size(s(9.))
            .line_height(s(12.))
            .opacity(0.83)
            .child(frame.detail.clone())
            .into_any_element(),
    };
    div()
        .w(px(width))
        .h(px(height))
        .flex()
        .flex_col()
        .gap(s(7.))
        .px(s(12.))
        .py(s(11.))
        .overflow_hidden()
        .rounded(s(look.radius))
        .border_1()
        .border_color(color(look.edge))
        .bg(color(look.paper))
        .text_color(color(look.ink))
        .child(head)
        .child(heading)
        .child(body)
        .children(action)
}

fn well(look: &palette::Sheet, scale: f32, text: impl Into<SharedString>) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4. * scale))
        .border_1()
        .border_dashed()
        .border_color(color(look.edge))
        .text_size(px(9. * scale))
        .opacity(0.7)
        .child(text.into())
        .into_any_element()
}
