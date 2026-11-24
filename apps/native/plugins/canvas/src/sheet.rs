//! A frame's sheet: the screen it stands for, drawn at any scale. The canvas
//! draws it zoomed, the full-screen room at a reading size and Play large,
//! all from this one function. Design applies the room's styling, Wireframe
//! strips it back for flow review; both keep the same elements. A design
//! frame's sheet is its element tree, drawn natively by [`artboard`].

use super::artboard::{self, Art, Laid};
use super::design::Tokens;
use super::model::{Frame, Layer, Representation, FRAME_H, FRAME_W, SCREEN_W, TAG_H};
use autopilot_shared::design::preview::preview_document;
use autopilot_ui::images::Picture;
use autopilot_ui::theme::color;
use autopilot_ui::web_preview::{self, web_preview};
use gpui::{
    div, img, prelude::*, px, AnyElement, App, Div, FontWeight, ObjectFit, SharedString, Stateful,
    Window,
};
use std::collections::HashMap;
use std::rc::Rc;

/// The sheets are the product being designed, not the app's chrome, so they
/// keep their own paper colours (as Design's previews keep `PAPER`).
pub mod palette {
    pub struct Sheet {
        pub paper: u32,
        pub ink: u32,
        pub action: u32,
        pub action_ink: u32,
        pub action_edge: u32,
        pub radius: f32,
    }

    pub const DESIGN: Sheet = Sheet {
        paper: 0xf4f6fd,
        ink: 0x182640,
        action: 0x263b70,
        action_ink: 0xffffff,
        action_edge: 0x263b70,
        radius: 7.,
    };
    /// A second direction, or a frame with a local style override.
    pub const ALTERNATIVE: Sheet = Sheet {
        paper: 0xfbf5ee,
        ink: 0x392e2a,
        action: 0x854c38,
        action_ink: 0xffffff,
        action_edge: 0x854c38,
        radius: 7.,
    };
    pub const WIREFRAME: Sheet = Sheet {
        paper: 0xe7e8ea,
        ink: 0x22262b,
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

/// A design frame's layout and what it is drawn with.
pub struct SheetArt<'a> {
    pub laid: &'a Rc<Laid>,
    pub tokens: &'a Tokens,
    pub images: &'a HashMap<String, Picture>,
    /// The element selected in this frame, outlined in Edit mode.
    pub selected: Option<&'a str>,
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
    /// A design frame's laid-out elements.
    pub art: Option<SheetArt<'a>>,
    /// An id unique to where the sheet is drawn.
    pub key: &'a str,
}

/// What a click on a sheet picked: a written screen's heading or action, or
/// one element of a design.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    Layer(Layer),
    Node(String),
}

/// Where a click on a sheet element goes.
pub type OnElement = Rc<dyn Fn(Pick, &mut Window, &mut App)>;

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
        art,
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
                .on_click(move |_, window, cx| on_element(Pick::Layer(layer), window, cx));
        }
        el.into_any_element()
    };

    // A design is its elements, fitted into the sheet and centred on it.
    if let (Some(art), Some(design)) = (art, frame.design.as_ref()) {
        let fit = (width / art.laid.w.max(1.) as f32).min(height / art.laid.h.max(1.) as f32);
        let on_pick = on_element.clone().map(|on_element| -> artboard::OnPick {
            Rc::new(move |id, window, cx| on_element(Pick::Node(id), window, cx))
        });
        let board = Art {
            root: &design.root,
            laid: art.laid,
            tokens: art.tokens,
            scale: fit,
            wire: repr == Representation::Wireframe,
            images: art.images,
            selected: art.selected.filter(|_| mode == Mode::Edit),
            on_pick,
        };
        let backdrop = board.backdrop();
        let sheet = div()
            .w(px(width))
            .h(px(height))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden();
        let sheet = match backdrop {
            Some(fill) => sheet.bg(fill),
            None => sheet.bg(color(look.paper)),
        };
        return sheet.child(artboard::render(board));
    }

    // An HTML screen is the page itself: no canvas card, head, heading or
    // action drawn around it. On the canvas it is the page's still (see
    // [`still`]), so it is drawn in the same frame as its frame and scales
    // with the zoom; full screen and Play show the live page, fitted by its
    // own script.
    if frame.kind == "html" {
        let body: AnyElement = if frame.html.is_empty() {
            well(look, scale, "No HTML page")
        } else if mode == Mode::Edit {
            match picture {
                // The still is the frame's shape, so it fills it exactly.
                Some(picture) => {
                    picture_body(look, scale, picture, ObjectFit::Fill, "Rendering screen…")
                }
                None => well(look, scale, "HTML page · open Full screen to view"),
            }
        } else if width > 0. && height > 0. && web_preview::SUPPORTED {
            web_preview(
                SharedString::from(format!("{key}-html")),
                fitted_document(&frame.html),
            )
            .size_full()
            .into_any_element()
        } else {
            well(look, scale, "HTML page · not available on this system")
        };
        return div()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .bg(color(look.paper))
            .child(body);
    }

    // An image screen is the picture itself.
    if frame.kind == "image" {
        let body = match picture {
            Some(picture) => picture_body(look, scale, picture, ObjectFit::Contain, "Loading image…"),
            None => well(look, scale, "Loading image…"),
        };
        return div()
            .w(px(width))
            .h(px(height))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .bg(color(look.paper))
            .child(body);
    }

    // A written screen: the heading, detail and action are its content. The
    // canvas draws its title above, so the screen carries no name row.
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
    div()
        .w(px(width))
        .h(px(height))
        .flex()
        .flex_col()
        .gap(s(7.))
        .px(s(12.))
        .py(s(11.))
        .overflow_hidden()
        .bg(color(look.paper))
        .text_color(color(look.ink))
        .child(heading)
        .child(
            div()
                .text_size(s(9.))
                .line_height(s(12.))
                .opacity(0.83)
                .child(frame.detail.clone()),
        )
        .children(action)
}

/// The app's screens are written for a 1280×960 window. The page lays out at
/// its design width and is scaled to fill whatever shows it: exactly 1 for
/// the canvas's still, which is rendered at that size, and the live view's
/// size in full screen and Play, so the screen is magnified instead of
/// revealing more of a full-size page.
fn fitted_document(body: &str) -> String {
    let script = format!(
        r#"<script>(()=>{{const root=document.documentElement;const design=Math.max(1,{},root.scrollWidth,document.body.scrollWidth);root.style.width=design+"px";root.style.height=Math.max(1,document.body.scrollHeight)+"px";root.style.transformOrigin="0 0";const fit=()=>{{root.style.transform="scale("+(window.innerWidth/design)+")"}};fit();for(let n=1;n<=10;n++)setTimeout(fit,n*80);addEventListener("resize",fit);new ResizeObserver(fit).observe(root)}})();</script>"#,
        SCREEN_W as u32
    );
    // Inside the body, so a page with a closing tag still runs the fitter.
    let fitted = match body.rfind("</body>") {
        Some(at) => format!("{}{}{}", &body[..at], script, &body[at..]),
        None => format!("{body}{script}"),
    };
    preview_document(&fitted)
}

/// A screen's picture scaled to its sheet by `fit`, at any zoom (never
/// capped at the picture's own pixel size, so it stays locked to the
/// frame), or a note while it loads or when it failed.
fn picture_body(
    look: &palette::Sheet,
    scale: f32,
    picture: &Picture,
    fit: ObjectFit,
    loading: &'static str,
) -> AnyElement {
    match picture {
        Picture::Ready { image, .. } => img(image.clone())
            .size_full()
            .object_fit(fit)
            .into_any_element(),
        Picture::Failed(reason) => well(look, scale, reason.clone()),
        Picture::Loading => well(look, scale, loading),
    }
}

/// The still an HTML frame shows on the canvas: its page laid out once at
/// the app's window size ([`SCREEN_W`] wide, the frame's shape), so the
/// zoom only scales the picture. `None` where WebKit is not available.
pub fn still(frame: &Frame, window: &mut Window, cx: &mut App) -> Option<Picture> {
    if frame.kind != "html" || frame.html.is_empty() || !web_preview::SUPPORTED {
        return None;
    }
    let width = SCREEN_W as f32;
    let height = (SCREEN_W * (FRAME_H - TAG_H) / FRAME_W) as f32;
    Some(web_preview::still(
        &SharedString::from(format!("canvas-still-{}", frame.id)),
        &frame.html,
        fitted_document,
        (width, height),
        window,
        cx,
    ))
}

fn well(look: &palette::Sheet, scale: f32, text: impl Into<SharedString>) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(8. * scale))
        .text_size(px(9. * scale))
        .text_color(color(look.ink))
        .opacity(0.7)
        .child(text.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::fitted_document;

    #[test]
    fn an_html_screen_lays_out_at_the_app_width_and_fits_its_frame() {
        let document = fitted_document("<!doctype html><html><body><p>Hi</p></body></html>");
        let script = document
            .find("transformOrigin")
            .expect("the fitter is in the document");
        assert!(
            script < document.rfind("</body>").unwrap(),
            "the fitter must sit inside the body, so it runs"
        );
        assert!(document.contains("1280"));
        assert!(document.contains("window.innerWidth/design"));
    }
}
