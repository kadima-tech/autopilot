//! The Workspace plugin: the Layout and Plugins sections it contributes to
//! Settings, where the user decides which views the app has, in what order,
//! with which tabs, and which plugins are on. Every change is a command to
//! the control plane, so it reaches every computer.

mod layout;
mod plugins;

use autopilot_kit::{screen, WriteStatus};
use autopilot_plugin::{Plugin, Registrar, View, ViewContext, Workspace};
use autopilot_shared::api::{run_command, ApiClient};
use autopilot_shared::layout::{KIND_COMMAND, KIND_VIEW};
use gpui::{AnyView, AppContext, Context};
use serde_json::Value;

pub const PLUGIN: &str = "autopilot.workspace";

pub struct WorkspacePlugin;

impl Plugin for WorkspacePlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.tab("layout", |context, _, cx| {
            Box::new(Tab(cx
                .new(|cx| layout::LayoutSettings::new(Shared::new(context, cx), cx))
                .into()))
        });
        registrar.tab("plugins", |context, window, cx| {
            Box::new(Tab(cx
                .new(|cx| plugins::PluginSettings::new(Shared::new(context, cx), window, cx))
                .into()))
        });
    }
}

struct Tab(AnyView);

impl View for Tab {
    fn element(&self) -> AnyView {
        self.0.clone()
    }
}

/// What both sections hold: the configuration as last served, and the one
/// write in flight.
struct Shared {
    context: ViewContext,
    app: Workspace,
    status: WriteStatus,
}

impl Shared {
    /// Keeps `V` redrawn with the configuration the control plane serves.
    fn new<V: Section>(context: ViewContext, cx: &mut Context<V>) -> Self {
        cx.observe(&context.workspace, |this: &mut V, workspace, cx| {
            this.shared().app = workspace.read(cx).clone();
            cx.notify();
        })
        .detach();
        let app = context.workspace.read(cx).clone();
        Self {
            context,
            app,
            status: WriteStatus::default(),
        }
    }

    fn client(&self) -> &ApiClient {
        &self.context.client
    }
}

trait Section: Sized + 'static {
    fn shared(&mut self) -> &mut Shared;

    /// Send one workspace command. Its effect arrives with the next served
    /// configuration, never optimistically; only a refusal is shown here.
    fn send(
        &mut self,
        kind: &'static str,
        payload: Value,
        fallback: &'static str,
        cx: &mut Context<Self>,
    ) {
        let shared = self.shared();
        if shared.status.busy {
            return;
        }
        shared.status.start();
        let client = shared.client().clone();
        cx.notify();
        screen::fetch(
            &client,
            cx,
            move |client| Ok(run_command(&client, kind, payload, fallback)),
            |this: &mut Self, result, _| {
                let status = &mut this.shared().status;
                status.busy = false;
                status.error = match result {
                    Ok(Ok(_)) => None,
                    Ok(Err(error)) => Some(error),
                    Err(error) => Some(error.to_string()),
                };
            },
        );
    }
}

/// Whether this build has the code for one client contribution.
fn has_code(shared: &Shared, kind: &str, reference: &str) -> bool {
    let registry = &shared.context.registry;
    match kind {
        KIND_VIEW => registry.has_view(reference),
        KIND_COMMAND => registry.command(reference).is_some(),
        // A widget set only adds to a chat; without it nothing is missing.
        _ => true,
    }
}
