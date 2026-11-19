//! Settings › Harness defaults: the install-wide Jev key. Projects without a
//! key of their own route models with it, and voice mode answers through it.

use autopilot_kit::jev_key::{JevKeyChanged, JevKeyField};
use autopilot_kit::screen::{self, section_head};
use autopilot_shared::api::ApiClient;
use autopilot_shared::jev_key;
use autopilot_shared::voice::InstallJevView;
use autopilot_ui::{hint_text, Panel, Surface, Tag};
use gpui::{div, prelude::*, px, Context, Entity, Subscription, Window};

pub struct InstallJevPanel {
    client: ApiClient,
    /// Whether a key exists, once the control plane has said.
    jev: Option<InstallJevView>,
    field: Entity<JevKeyField>,
    _changed: Subscription,
}

impl InstallJevPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            JevKeyField::new(
                client.clone(),
                jev_key::INSTALL_NOTES,
                jev_key::INSTALL_FIELD_HINT,
                |client, key| client.save_install_jev_key(key).map(|_| ()),
                cx,
            )
        });
        let _changed = cx.subscribe(&field, |this, _, _: &JevKeyChanged, cx| this.read(cx));
        let mut panel = Self { client, jev: None, field, _changed };
        panel.read(cx);
        panel
    }

    pub fn jev(&self) -> Option<&InstallJevView> {
        self.jev.as_ref()
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        screen::fetch(
            &self.client,
            cx,
            |client| client.install_jev(),
            |this: &mut Self, result, cx| {
                this.jev = result.ok();
                let removable = this.jev.as_ref().is_some_and(jev_key::install_removable);
                this.field.update(cx, |field, cx| field.set_removable(removable, cx));
            },
        );
    }
}

impl Render for InstallJevPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let configured = self.jev.as_ref().is_some_and(|jev| jev.configured);
        Panel::new()
            .surface(Surface::Raised)
            .p(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head(jev_key::INSTALL_TITLE, None))
                    .child(div().flex_1())
                    .child(Tag::new(jev_key::tag(configured))),
            )
            .child(hint_text(jev_key::INSTALL_USES))
            .children(self.jev.as_ref().map(|jev| hint_text(jev_key::install_line(jev))))
            .child(self.field.clone())
    }
}
