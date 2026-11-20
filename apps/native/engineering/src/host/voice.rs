//! Voice mode in the host: where a voice target takes the window, and
//! keeping the views and the state file in step with the service.

use super::AppWindow;
use crate::voice::{ServiceEvent, VoiceService};
use autopilot_plugin::{intents, Intent};
use autopilot_shared::present::ProjectScope;
use autopilot_shared::attention;
use autopilot_shared::voice::command::{self, Scene, SceneProject, SceneTicket, SceneWaiting};
use autopilot_shared::voice::{view, TargetKind, VoiceTarget, VoiceView};
use gpui::{Context, Entity, Window};
use serde_json::Value;

/// The Voice section's id in the Settings layout.
const VOICE_SECTION: &str = "voice";

/// How the window shows a voice target.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Step {
    Intent(Intent),
    /// A task by id: the host knows whether it is a design task or a board
    /// card.
    Task { id: String, highlight: Value },
    /// Show the view that handles an intent, under All Work, selecting nothing.
    Show(&'static str),
    Preferences,
    /// Settings on one section, by its layout id.
    SettingsSection(String),
    /// One of the layout's views by its id, on one of its tabs when named.
    View {
        screen: String,
        tab: Option<String>,
        project: Option<String>,
    },
}

/// Where a target goes. Every intent carries the whole target as its
/// `highlight` argument, for the view to mark what was meant; no view reads
/// it yet. `None` for a target missing the id its kind needs.
pub(super) fn step(target: &VoiceTarget) -> Option<Step> {
    let highlight = serde_json::to_value(target).ok()?;
    let intent = |name: &str| {
        let intent = Intent::new(name).with(intents::HIGHLIGHT, highlight.clone());
        match &target.project_id {
            Some(project) => intent.in_project(project.clone()),
            None => intent,
        }
    };
    let workstream = |id: &String| intent(intents::WORKSTREAM_OPEN).with("id", id.clone());
    Some(match &target.kind {
        TargetKind::Project => {
            Step::Intent(intent(intents::PROJECT_OPEN).with("id", target.project_id.clone()?))
        }
        TargetKind::Board => Step::Intent(intent(intents::BOARD_OPEN)),
        TargetKind::Task => match &target.task_id {
            Some(id) => Step::Task {
                id: id.clone(),
                highlight,
            },
            None => Step::Intent(intent(intents::BOARD_OPEN)),
        },
        TargetKind::Workstream | TargetKind::Approval => {
            Step::Intent(workstream(target.workstream_id.as_ref()?))
        }
        TargetKind::Decision => {
            let pm = intent(intents::PM_OPEN);
            Step::Intent(match &target.conversation_id {
                Some(conversation) => pm.with("conversation", conversation.clone()),
                None => pm,
            })
        }
        TargetKind::Design => {
            Step::Intent(intent(intents::DESIGN_TASK_OPEN).with("id", target.task_id.clone()?))
        }
        TargetKind::Settings => match &target.project_id {
            Some(project) => {
                Step::Intent(intent(intents::PROJECT_SETTINGS_OPEN).with("id", project.clone()))
            }
            None => Step::Preferences,
        },
        // Engineering's sidebar leads with the Needs Action group.
        TargetKind::NeedsYou => match &target.workstream_id {
            Some(id) => Step::Intent(workstream(id)),
            None => Step::Show(intents::WORKSTREAM_OPEN),
        },
        TargetKind::Notes => {
            target.project_id.as_ref()?;
            Step::Intent(intent(intents::NOTES_OPEN))
        }
        TargetKind::HeadOfProduct => Step::Intent(intent(intents::SUPERVISOR_OPEN)),
        TargetKind::SettingsSection => Step::SettingsSection(target.section.clone()?),
        TargetKind::View => Step::View {
            screen: target.screen.clone()?,
            tab: target.tab.clone(),
            project: target.project_id.clone(),
        },
    })
}

impl AppWindow {
    pub(super) fn on_voice_event(
        &mut self,
        _: &Entity<VoiceService>,
        event: &ServiceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ServiceEvent::Navigate(target) => self.show_target(target, window, cx),
            ServiceEvent::Changed => self.sync_voice(cx),
            ServiceEvent::OpenSettings => self.open_settings_section(VOICE_SECTION, window, cx),
        }
    }

    fn show_target(&mut self, target: &VoiceTarget, window: &mut Window, cx: &mut Context<Self>) {
        match step(target) {
            Some(Step::Intent(intent)) => self.dispatch(intent, window, cx),
            Some(Step::Task { id, highlight }) => self.open_task(&id, Some(highlight), false, window, cx),
            Some(Step::Show(handles)) => {
                self.set_scope(ProjectScope::All, cx);
                self.show_handler(handles, window, cx);
            }
            Some(Step::Preferences) => self.open_preferences(window, cx),
            Some(Step::SettingsSection(section)) => self.open_settings_section(&section, window, cx),
            Some(Step::View {
                screen,
                tab,
                project,
            }) => {
                if let Some(project) = project {
                    self.set_scope(ProjectScope::Project(project), cx);
                }
                self.show_screen(&screen, tab.as_deref(), window, cx);
            }
            None => {}
        }
    }

    /// Show a view by its layout id and, when one is named, the tab of it
    /// with that id. Settings' tabs are its sections.
    fn show_screen(&mut self, screen: &str, tab: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let preferences = self
            .app(cx)
            .config
            .resolved
            .preferences_view()
            .is_some_and(|view| view.id == screen);
        match tab {
            Some(section) if preferences => self.open_settings_section(section, window, cx),
            _ => {
                self.show_view(screen, window, cx);
                if let (Some(tab), Some(open)) = (tab, self.views.get(screen)) {
                    open.view
                        .handle(&Intent::new(intents::TAB_SHOW).with("tab", tab), window, cx);
                }
            }
        }
    }

    /// Give the views the service's current state, and save the settings
    /// when they changed.
    pub(super) fn sync_voice(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.voice.read(cx).snapshot().clone();
        let settings_changed = snapshot.settings != self.saved.voice;
        // Every command is preceded by a change of state (the wake phrase, or a reply ending), so this is current when one is heard.
        let scene = self.voice_scene(cx);
        self.voice.update(cx, |voice, _| voice.set_scene(scene));
        self.workspace.update(cx, |app, cx| {
            if app.voice != snapshot {
                app.voice = snapshot;
                cx.notify();
            }
        });
        if settings_changed {
            self.save_state(cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_voice(&mut self, cx: &mut Context<Self>) {
        self.voice.update(cx, |voice, cx| voice.toggle(cx));
    }

    /// What a spoken command is answered from without asking the control plane.
    fn voice_scene(&self, cx: &Context<Self>) -> Scene {
        let app = self.app(cx);
        let project_name = |id: &str| app.project(id).map(|project| project.name.clone()).unwrap_or_default();
        let tasks = self.tasks.borrow();
        Scene {
            view: Some(self.voice_view(cx)),
            projects: app
                .projects
                .iter()
                .map(|project| SceneProject { id: project.id.clone(), name: project.name.clone() })
                .collect(),
            screens: command::screens(&app.config),
            tickets: tasks
                .all()
                .filter(|task| !task.ignored)
                .filter_map(|task| {
                    let identifier = task.identifier.as_deref().map(str::trim).filter(|identifier| !identifier.is_empty())?;
                    Some(SceneTicket {
                        id: task.id.clone(),
                        project_id: task.project_id.clone(),
                        identifier: identifier.to_owned(),
                        title: task.title.clone(),
                        status: task.status.clone(),
                    })
                })
                .collect(),
            waiting: app.loaded.then(|| {
                attention::collect(&app.workstreams)
                    .into_iter()
                    .map(|record| SceneWaiting {
                        project_name: app
                            .workstreams
                            .iter()
                            .find(|workstream| workstream.id == record.workstream_id)
                            .map(|workstream| project_name(&workstream.project_id))
                            .unwrap_or_default(),
                        workstream_title: record.workstream_title,
                        kind: record.kind,
                        detail: if record.detail.is_empty() { record.title } else { record.detail },
                        created_at: record.created_at,
                    })
                    .collect()
            }),
            last_reply_asked: false,
        }
    }

    /// What the window shows now, as each voice command reports it.
    fn voice_view(&self, cx: &Context<Self>) -> VoiceView {
        let state = match self.views.get(&self.active) {
            Some(open) => Some(open.view.state(cx)),
            None => self.saved.views.get(&self.active).cloned(),
        };
        view::current(&self.active, self.app(cx).scope.project_id(), state.as_ref())
    }

    pub(crate) fn open_settings_section(&mut self, section: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_preferences(window, cx);
        let Some(id) = self
            .app(cx)
            .config
            .resolved
            .preferences_view()
            .map(|view| view.id.clone())
        else {
            return;
        };
        if let Some(open) = self.views.get(&id) {
            let intent = Intent::new(intents::SETTINGS_SECTION_OPEN).with("section", section);
            open.view.handle(&intent, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target(kind: TargetKind) -> VoiceTarget {
        VoiceTarget {
            kind,
            project_id: Some("proj_1".into()),
            task_id: Some("ptask_1".into()),
            workstream_id: Some("ws_1".into()),
            conversation_id: Some("conv_1".into()),
            action_id: Some("act_1".into()),
            approval_id: Some("apr_1".into()),
            section: Some("voice".into()),
            screen: Some("planning".into()),
            tab: Some("board".into()),
        }
    }

    fn intent(target: &VoiceTarget) -> Intent {
        match step(target) {
            Some(Step::Intent(intent)) => intent,
            other => panic!("expected an intent for {:?}, got {other:?}", target.kind),
        }
    }

    #[test]
    fn every_kind_goes_to_the_view_that_shows_it() {
        let cases = [
            (TargetKind::Project, intents::PROJECT_OPEN, Some(("id", "proj_1"))),
            (TargetKind::Board, intents::BOARD_OPEN, None),
            (TargetKind::Workstream, intents::WORKSTREAM_OPEN, Some(("id", "ws_1"))),
            (TargetKind::Approval, intents::WORKSTREAM_OPEN, Some(("id", "ws_1"))),
            (TargetKind::Decision, intents::PM_OPEN, Some(("conversation", "conv_1"))),
            (TargetKind::Design, intents::DESIGN_TASK_OPEN, Some(("id", "ptask_1"))),
            (TargetKind::Settings, intents::PROJECT_SETTINGS_OPEN, Some(("id", "proj_1"))),
            (TargetKind::NeedsYou, intents::WORKSTREAM_OPEN, Some(("id", "ws_1"))),
            (TargetKind::Notes, intents::NOTES_OPEN, None),
            (TargetKind::HeadOfProduct, intents::SUPERVISOR_OPEN, None),
        ];
        let count = cases.len();
        for (kind, name, argument) in cases {
            let target = target(kind);
            let intent = intent(&target);
            assert_eq!(intent.name, name, "{kind:?}");
            assert_eq!(
                intent.scope,
                Some(ProjectScope::Project("proj_1".into())),
                "{kind:?} opens in its project"
            );
            if let Some((key, value)) = argument {
                assert_eq!(intent.text(key), Some(value), "{kind:?}");
            }
            assert_eq!(
                intent.args[intents::HIGHLIGHT],
                serde_json::to_value(&target).unwrap(),
                "{kind:?} carries what to highlight"
            );
        }
        assert_eq!(
            count + 3,
            TargetKind::ALL.len(),
            "a task, a settings section and a view are the kinds that are not an intent"
        );
    }

    #[test]
    fn a_view_is_shown_by_its_layout_id_on_the_tab_named() {
        assert_eq!(
            step(&target(TargetKind::View)),
            Some(Step::View {
                screen: "planning".into(),
                tab: Some("board".into()),
                project: Some("proj_1".into()),
            })
        );
        let bare = VoiceTarget {
            screen: Some("engineering".into()),
            ..VoiceTarget::of(TargetKind::View)
        };
        assert_eq!(
            step(&bare),
            Some(Step::View {
                screen: "engineering".into(),
                tab: None,
                project: None,
            })
        );
        let wire = json!({ "type": "ui.focus", "payload": { "target": { "kind": "view", "screen": "design" }, "reason": "The Design view" } });
        let Some(autopilot_shared::voice::VoiceEvent::Focus(read)) = autopilot_shared::voice::VoiceEvent::read(&wire) else {
            panic!("expected a focus");
        };
        assert_eq!(
            step(&read),
            Some(Step::View {
                screen: "design".into(),
                tab: None,
                project: None,
            })
        );
    }

    #[test]
    fn a_task_is_opened_by_the_host_which_knows_design_tasks_from_board_cards() {
        let task = target(TargetKind::Task);
        assert_eq!(
            step(&task),
            Some(Step::Task {
                id: "ptask_1".into(),
                highlight: serde_json::to_value(&task).unwrap(),
            })
        );
        let no_id = VoiceTarget {
            task_id: None,
            ..task
        };
        assert_eq!(intent(&no_id).name, intents::BOARD_OPEN);
    }

    #[test]
    fn a_settings_section_opens_settings_on_that_section() {
        assert_eq!(
            step(&target(TargetKind::SettingsSection)),
            Some(Step::SettingsSection("voice".into()))
        );
        let accounts = VoiceTarget {
            section: Some("accounts".into()),
            ..VoiceTarget::of(TargetKind::SettingsSection)
        };
        assert_eq!(step(&accounts), Some(Step::SettingsSection("accounts".into())));
    }

    #[test]
    fn targets_without_a_project_go_to_the_app_wide_view() {
        let bare = VoiceTarget::of;
        assert_eq!(step(&bare(TargetKind::Settings)), Some(Step::Preferences));
        assert_eq!(
            step(&bare(TargetKind::NeedsYou)),
            Some(Step::Show(intents::WORKSTREAM_OPEN))
        );
        let pm = intent(&bare(TargetKind::Decision));
        assert_eq!((pm.name.as_str(), pm.scope.clone()), (intents::PM_OPEN, None));
        assert_eq!(pm.text("conversation"), None);
        assert_eq!(intent(&bare(TargetKind::Board)).scope, None);
        let head = intent(&bare(TargetKind::HeadOfProduct));
        assert_eq!((head.name.as_str(), head.scope.clone()), (intents::SUPERVISOR_OPEN, None));
    }

    #[test]
    fn a_target_missing_its_id_or_of_an_unknown_kind_goes_nowhere() {
        for kind in [
            TargetKind::Project,
            TargetKind::Workstream,
            TargetKind::Approval,
            TargetKind::Design,
            TargetKind::Notes,
            TargetKind::SettingsSection,
            TargetKind::View,
        ] {
            assert_eq!(step(&VoiceTarget::of(kind)), None, "{kind:?}");
        }
        let unknown = json!({ "type": "ui.focus", "payload": { "target": { "kind": "calendar", "projectId": "proj_1" } } });
        assert_eq!(autopilot_shared::voice::VoiceEvent::read(&unknown), None);
    }
}
