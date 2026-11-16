//! The Hello example plugin's client half: one view, drawn with GPUI
//! directly. A plugin's view is an ordinary GPUI entity, so it is not limited
//! to Autopilot's own components.
//!
//! The crate exposes `plugin()`, which the build Autopilot generates for a
//! computer calls to register what the plugin contributes.

use autopilot_plugin::{Plugin, Registrar, View};
use gpui::{div, prelude::*, px, rgb, AnyView, AppContext, Context, Entity, MouseButton, Window};

struct HelloView {
    greetings: u32,
}

impl Render for HelloView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .child(div().text_size(px(22.)).child("Hello from a plugin"))
            .child(format!("Greeted {} times", self.greetings))
            .child(
                div()
                    .id("hello-greet")
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(rgb(0x2f6fed))
                    .text_color(rgb(0xffffff))
                    .cursor_pointer()
                    .child("Greet")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.greetings += 1;
                            cx.notify();
                        }),
                    ),
            )
    }
}

struct Hello(Entity<HelloView>);

impl View for Hello {
    fn element(&self) -> AnyView {
        self.0.clone().into()
    }
}

struct HelloPlugin;

impl Plugin for HelloPlugin {
    /// The manifest's id; what the plugin contributes is named under it.
    fn id(&self) -> &'static str {
        "example.hello"
    }

    fn register(&self, registrar: &mut Registrar) {
        // `view` is the contribution id in the manifest's `contributes`.
        registrar.view("view", |_, _, cx| {
            Box::new(Hello(cx.new(|_| HelloView { greetings: 0 })))
        });
    }
}

/// What the generated build calls.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(HelloPlugin)
}
