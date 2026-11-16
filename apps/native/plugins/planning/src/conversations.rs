//! The project's conversations: picking, opening and creating one, opening a
//! breakout, and the autonomy policy.

use super::backend::PlanningBackend;
use super::{Busy, PlanningScreen};
use autopilot_chat::{chat_view, ApiChatSource, ChatIntent};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::planning::{
    autonomy_settings, PlanningConversation, PlanningTab, PlanningTarget,
};
use gpui::{prelude::*, Context};
use std::sync::Arc;

impl PlanningScreen {
    pub(super) fn conversations(&self) -> &[PlanningConversation] {
        self.overview
            .as_ref()
            .map(|o| o.conversations.as_slice())
            .unwrap_or(&[])
    }

    pub(super) fn conversation(&self, id: &str) -> Option<&PlanningConversation> {
        self.conversations().iter().find(|c| c.id == id)
    }

    /// The newest PM thread, else the newest conversation, as the web picks.
    pub(super) fn default_conversation(&self) -> Option<String> {
        let list = self.conversations();
        list.iter()
            .find(|c| !c.is_breakout() && !c.is_external())
            .or_else(|| list.first())
            .map(|c| c.id.clone())
    }

    pub(super) fn select(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversation(&id).cloned() else {
            return;
        };
        if let Some((current, _)) = &mut self.chat {
            if current.id == conversation.id {
                *current = conversation;
                return;
            }
        }
        let backend = Arc::new(PlanningBackend {
            conversation: conversation.clone(),
        });
        let client = self.client.clone();
        let source = cx.new(|cx| ApiChatSource::new(client, backend, cx));
        self._intents = Some(cx.subscribe(&source, |this, _, intent: &ChatIntent, cx| {
            match PlanningTarget::parse(&intent.target) {
                Some(PlanningTarget::Breakout { conversation_id }) => {
                    this.open_conversation(conversation_id, cx);
                }
                Some(PlanningTarget::Memory { memory_id }) => {
                    this.set_tab(PlanningTab::Memory, cx);
                    this.open_memory(memory_id, cx);
                }
                _ => {}
            }
        }));
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        if let Some(project) = &self.project {
            self.remembered.insert(project.clone(), id);
        }
        self.chat = Some((conversation, chat));
        self.write_error = None;
        self.sync_transcript(cx);
        self.load_tab(cx);
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    /// Switch to a conversation and show it, as opening a breakout does on
    /// the web.
    pub(super) fn open_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        self.select(id, cx);
        self.set_tab(PlanningTab::Conversation, cx);
    }

    pub(super) fn create(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.creating {
            return;
        }
        self.creating = true;
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_create(&project, "Project manager"),
            |this, result, cx| {
                this.creating = false;
                match result {
                    Ok(conversation) => {
                        let id = conversation.id.clone();
                        if let Some(overview) = this.overview.as_mut() {
                            overview.conversations.insert(0, conversation);
                        }
                        this.open_conversation(id, cx);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
    }

    /// `PUT …/planning/settings` with the new policy; the header shows the
    /// saved value once the overview reloads.
    pub(super) fn set_autonomy(&mut self, autonomy: &'static str, cx: &mut Context<Self>) {
        let (Some(project), Some(overview)) = (self.project.clone(), self.overview.as_ref()) else {
            return;
        };
        if self.busy.is_some() || overview.autonomy() == Some(autonomy) {
            return;
        }
        let settings = autonomy_settings(&overview.settings, autonomy);
        self.busy = Some(Busy::Autonomy);
        self.write_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_settings(&project, settings),
            |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(_) => this.load(cx),
                    Err(error) => this.write_error = Some(error.message()),
                }
            },
        );
    }

    /// Open a breakout from the open PM thread (the web's New breakout
    /// dialog), then switch to it.
    pub(super) fn open_breakout(&mut self, cx: &mut Context<Self>) {
        let Some((conversation, _)) = &self.chat else {
            return;
        };
        if conversation.is_breakout() || conversation.is_external() || self.busy.is_some() {
            return;
        }
        let title = match self.breakout_title.read(cx).text().trim() {
            "" => "Focused breakout".to_owned(),
            title => title.to_owned(),
        };
        let problem = self.breakout_problem.read(cx).text().trim().to_owned();
        if problem.is_empty() {
            self.write_error = Some("Describe the problem this breakout should focus on.".into());
            cx.notify();
            return;
        }
        let parent = conversation.id.clone();
        self.busy = Some(Busy::Breakout);
        self.write_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_breakout(&parent, &title, &problem),
            |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(breakout) => {
                        this.breakout_title.update(cx, |input, cx| input.clear(cx));
                        this.breakout_problem
                            .update(cx, |input, cx| input.clear(cx));
                        this.want = Some(breakout.conversation_id);
                        this.tab = PlanningTab::Conversation;
                        this.load(cx);
                        cx.emit(ScreenEvent::Changed);
                    }
                    Err(error) => this.write_error = Some(error.message()),
                }
            },
        );
    }
}
