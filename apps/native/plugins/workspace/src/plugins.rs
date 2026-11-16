//! Settings → Plugins: what is installed, whether each is on, and installing
//! one from its manifest.

use crate::{has_code, Section, Shared, PLUGIN};
use autopilot_kit::panel::{empty, panel, prose};
use autopilot_shared::layout::{InstalledPlugin, PluginSource};
use autopilot_shared::layout_edit::missing_here;
use autopilot_shared::local_plugins::{self, LAUNCH_COMMAND, RELAUNCH_EXIT_CODE};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{mono, Banner, Button, Checkbox, Field, Tag, TextInput};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, SharedString, Window};
use serde_json::{json, Value};

const INSTALL_FAILED: &str = "The plugin could not be installed.";
const CHANGE_FAILED: &str = "The plugin could not be changed.";
/// Settings hosts these sections and this plugin provides them; with either
/// off there would be no way back in.
const KEEPS_SETTINGS_REACHABLE: [&str; 2] = ["autopilot.settings", PLUGIN];

pub struct PluginSettings {
    shared: Shared,
    /// A git source to install from: its address and the revision to fetch.
    source_url: Entity<TextInput>,
    source_rev: Entity<TextInput>,
    manifest: Entity<TextInput>,
    /// Why the pasted manifest was not sent.
    invalid: Option<String>,
    /// Whether the plugin being installed may run its own programs on worker
    /// computers. Off for every install until it is ticked again.
    allow_worker: bool,
    /// What happened to the last "Install on this computer".
    here: Option<Result<String, String>>,
}

/// The permission a plugin's worker code needs approved at install.
const WORKER_EXECUTE: &str = "worker:execute";

impl Section for PluginSettings {
    fn shared(&mut self) -> &mut Shared {
        &mut self.shared
    }
}

impl PluginSettings {
    pub fn new(shared: Shared, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let manifest = cx.new(|cx| {
            TextInput::new("Paste a plugin manifest (JSON)", cx)
                .multiline(12)
                .min_rows(4)
        });
        cx.observe(&manifest, |_, _, cx| cx.notify()).detach();
        let source_url = cx.new(|cx| TextInput::new("https://example.com/acme/plugin.git", cx));
        let source_rev = cx.new(|cx| TextInput::new("A tag, branch or commit", cx));
        cx.observe(&source_url, |_, _, cx| cx.notify()).detach();
        cx.observe(&source_rev, |_, _, cx| cx.notify()).detach();
        Self {
            shared,
            source_url,
            source_rev,
            manifest,
            invalid: None,
            allow_worker: false,
            here: None,
        }
    }

    fn set_enabled(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        let kind = if enabled {
            "plugin.enable"
        } else {
            "plugin.disable"
        };
        self.send(kind, json!({ "pluginId": id }), CHANGE_FAILED, cx);
    }

    fn uninstall(&mut self, id: String, cx: &mut Context<Self>) {
        self.send(
            "plugin.uninstall",
            json!({ "pluginId": id }),
            CHANGE_FAILED,
            cx,
        );
    }

    /// Send an install with what was approved for it, and withdraw the
    /// approval so the next plugin is asked about on its own.
    fn send_install(&mut self, mut payload: Value, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.allow_worker) {
            payload["approve"] = json!([WORKER_EXECUTE]);
        }
        self.send("plugin.install", payload, INSTALL_FAILED, cx);
    }

    /// Install from a git source: the control plane fetches that revision
    /// and reads the plugin's manifest from it.
    fn install_source(&mut self, cx: &mut Context<Self>) {
        let url = self.source_url.read(cx).text().trim().to_owned();
        let rev = self.source_rev.read(cx).text().trim().to_owned();
        self.invalid = None;
        self.send_install(
            json!({ "source": { "kind": "git", "url": url, "rev": rev } }),
            cx,
        );
        self.source_url.update(cx, |input, cx| input.clear(cx));
        self.source_rev.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        let text = self.manifest.read(cx).text().trim().to_owned();
        match serde_json::from_str::<Value>(&text) {
            Ok(manifest) if manifest.is_object() => {
                self.invalid = None;
                self.send_install(json!({ "manifest": manifest }), cx);
                self.manifest.update(cx, |input, cx| input.clear(cx));
            }
            Ok(_) => self.invalid = Some("A manifest is a JSON object.".to_owned()),
            Err(error) => self.invalid = Some(format!("That is not valid JSON: {error}")),
        }
        cx.notify();
    }

    /// Agree to build a plugin's client code into this computer's app. The
    /// launcher does the fetching and building: started by it, the app exits
    /// with the code that asks for that; otherwise the agreement is kept for
    /// the next time it is.
    fn install_here(&mut self, key: String, cx: &mut Context<Self>) {
        let recorded = local_plugins::support_dir()
            .ok_or_else(|| "This computer has no folder to keep the approval in.".to_owned())
            .and_then(|dir| local_plugins::approve(&dir, &key).map_err(|error| error.to_string()));
        self.here = Some(match recorded {
            Ok(()) if local_plugins::launched_by_script() => std::process::exit(RELAUNCH_EXIT_CODE),
            Ok(()) => Ok(format!(
                "Approved on this computer. Start the app with `{LAUNCH_COMMAND}` to build the plugin in."
            )),
            Err(error) => Err(format!("The approval could not be saved: {error}")),
        });
        cx.notify();
    }

    fn row(&self, plugin: &InstalledPlugin, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let manifest = &plugin.manifest;
        let busy = self.shared.status.busy;
        let id = manifest.id.clone();
        let missing = plugin.enabled
            && missing_here(manifest, |kind, reference| {
                has_code(&self.shared, kind, reference)
            });
        let locked = KEEPS_SETTINGS_REACHABLE.contains(&manifest.id.as_str());
        let toggle = {
            let (id, enabled) = (id.clone(), plugin.enabled);
            Button::new(
                SharedString::from(format!("plugin-toggle-{id}")),
                if enabled { "Turn off" } else { "Turn on" },
            )
            .disabled(busy || (enabled && locked))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.set_enabled(id.clone(), !enabled, cx)
            }))
        };
        let uninstall = (!plugin.builtin).then(|| {
            let id = id.clone();
            Button::new(
                SharedString::from(format!("plugin-uninstall-{id}")),
                "Uninstall",
            )
            .danger()
            .disabled(busy)
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.uninstall(id.clone(), cx)),
            )
        });
        // Only code this computer could fetch and build is offered.
        let install_here = manifest
            .client
            .as_ref()
            .filter(|_| missing)
            .and_then(|_| local_plugins::approval_key(&manifest.id, &manifest.source))
            .map(|key| {
                Button::new(
                    SharedString::from(format!("plugin-here-{id}")),
                    "Install on this computer",
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.install_here(key.clone(), cx)
                }))
            });
        let source = match &manifest.source {
            PluginSource::Builtin => "Built in".to_owned(),
            PluginSource::Git { url, rev } => format!("{url} at {rev}"),
            PluginSource::Path { path } => format!("Folder {path} on the control plane"),
            PluginSource::Other => "From a source this version cannot fetch".to_owned(),
        };
        div()
            .flex()
            .items_start()
            .gap(px(10.))
            .py(px(6.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_color(color(base.text))
                                    .child(manifest.name.clone()),
                            )
                            .child(mono(manifest.version.clone()))
                            .when(!plugin.enabled, |el| el.child(Tag::new("Off")))
                            .when(missing, |el| {
                                el.child(Tag::new("Not installed on this computer"))
                            }),
                    )
                    .when(!manifest.description.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(text::control())
                                .text_color(color(base.dim))
                                .child(manifest.description.clone()),
                        )
                    })
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(format!("{} · {source}", manifest.id)),
                    )
                    .when(!manifest.permissions.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(text::small())
                                .text_color(color(base.faint))
                                .child(format!("Asks for {}", manifest.permissions.join(", "))),
                        )
                    })
                    .children(
                        plugin
                            .server_problem()
                            .filter(|_| plugin.enabled)
                            .map(|problem| {
                                div()
                                    .text_size(text::small())
                                    .text_color(color(base.red))
                                    .child(problem)
                            }),
                    )
                    .when(!manifest.requires.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(text::small())
                                .text_color(color(base.faint))
                                .child(format!("Needs {}", manifest.requires.join(", "))),
                        )
                    }),
            )
            .children(install_here)
            .child(toggle)
            .children(uninstall)
            .into_any_element()
    }
}

impl Render for PluginSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plugins = self.shared.app.config.plugins.clone();
        let rows: Vec<AnyElement> = plugins.iter().map(|plugin| self.row(plugin, cx)).collect();
        let busy = self.shared.status.busy;
        let filled = |input: &Entity<TextInput>| !input.read(cx).text().trim().is_empty();
        let can_install = !busy && filled(&self.manifest);
        let can_fetch = !busy && filled(&self.source_url) && filled(&self.source_rev);
        let fetch = Button::new("plugin-install-source", "Install")
            .primary()
            .disabled(!can_fetch)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.install_source(cx)));
        let allow_worker = Checkbox::new(
            "plugin-allow-worker",
            "Let this plugin run its own programs on my worker computers",
        )
        .checked(self.allow_worker)
        .disabled(busy)
        .on_toggle(cx.listener(|this, allowed: &bool, _, cx| {
            this.allow_worker = *allowed;
            cx.notify();
        }));
        let install = Button::new("plugin-install", "Install")
            .primary()
            .disabled(!can_install)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.install(cx)));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .children(self.shared.status.banners())
            .children(self.here.clone().map(|outcome| match outcome {
                Ok(note) => Banner::neutral(note),
                Err(error) => Banner::error(error),
            }))
            .child(
                panel("Installed", Some(plugins.len()), Vec::new())
                    .when(rows.is_empty(), |el| {
                        el.child(empty("No plugins are installed."))
                    })
                    .children(rows),
            )
            .child(
                panel("Install a plugin", None, Vec::new())
                    .child(prose(
                        "Installing adds the plugin for every computer on this control plane. \
                         The control plane fetches the plugin's code from its git repository \
                         at the revision you give and runs its server part in a process of its \
                         own, which can read only the plugin's folder and its own stored data. \
                         A plugin that adds a harness also has a part that runs on your worker \
                         computers, with everything a worker can reach; it is installed only if \
                         you allow that below.",
                    ))
                    .child(Field::new("Git repository", self.source_url.clone()))
                    .child(Field::new("Revision", self.source_rev.clone()))
                    .child(allow_worker)
                    .child(div().flex().child(fetch)),
            )
            .child(
                panel("Install from a manifest", None, Vec::new())
                    .child(prose(
                        "For a plugin with no server code. Its views appear once they are \
                         placed in Layout. Each computer builds the plugin's code into its own \
                         app: choose Install on this computer beside the plugin, on each one.",
                    ))
                    .child(self.manifest.clone())
                    .children(self.invalid.clone().map(Banner::error))
                    .child(div().flex().child(install)),
            )
    }
}
