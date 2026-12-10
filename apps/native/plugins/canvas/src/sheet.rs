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

/// The product being designed, not the app's chrome, so they keep their own paper colours.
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
    pub const SELECTED: u32 = 0x86abff;
    pub const PICKED: u32 = 0x406acc;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Edit,
    Focus,
    Play,
}

pub struct SheetArt<'a> {
    pub laid: &'a Rc<Laid>,
    pub tokens: &'a Tokens,
    pub images: &'a HashMap<String, Picture>,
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
    pub picked: Option<Layer>,
    pub picture: Option<&'a Picture>,
    pub art: Option<SheetArt<'a>>,
    pub key: &'a str,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    Layer(Layer),
    Node(String),
}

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

    // On the canvas an HTML screen is its page's still, scaling with the zoom; full screen and Play show the live page, fitted by its own script.
    if frame.kind == "html" {
        let body: AnyElement = if frame.html.is_empty() {
            well(look, scale, "No HTML page")
        } else if mode == Mode::Edit {
            match picture {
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

    // The canvas draws its title above, so the screen carries no name row.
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

/// Pages are written for a 1280×960 window and scaled to fill whatever shows them, magnified rather than revealing more page.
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

/// Never capped at the picture's own pixel size, so it stays locked to the frame.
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

/// Laid out once at the app's window size, so the zoom only scales it; `None` where WebKit is not available.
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
