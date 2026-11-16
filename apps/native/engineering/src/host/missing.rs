//! What stands in for a view whose plugin is installed on the control plane
//! but whose code this computer does not have.

use autopilot_plugin::View;
use autopilot_ui::EmptyNote;
use gpui::{div, prelude::*, AnyView, App, AppContext, Context, Entity, SharedString, Window};

struct MissingView {
    notice: SharedString,
}

impl Render for MissingView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(EmptyNote::new(self.notice.clone()))
    }
}

struct Missing(Entity<MissingView>);

impl View for Missing {
    fn element(&self) -> AnyView {
        self.0.clone().into()
    }
}

pub fn notice(title: &str, plugin: &str) -> String {
    format!(
        "{title} is provided by the {plugin} plugin, which is not installed on this computer. \
         Install it here from Settings → Plugins to use this view."
    )
}

pub fn view(title: &str, plugin: &str, cx: &mut App) -> Box<dyn View> {
    let notice = notice(title, plugin).into();
    Box::new(Missing(cx.new(|_| MissingView { notice })))
}
