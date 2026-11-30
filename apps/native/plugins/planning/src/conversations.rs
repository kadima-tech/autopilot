//! The project's conversations: picking, opening and creating one, opening a
//! breakout, and the autonomy policy.

use super::{Busy, PlanningScreen};
use autopilot_chat::{chat_view, ApiChatSource, ChatEvent, ChatIntent};
use autopilot_kit::planning_chat::PlanningBackend;
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::ApiResult;
use autopilot_shared::planning::{
    autonomy_settings, PlanningBreakout, PlanningConversation, PlanningTab, PlanningTarget,
};
use gpui::{prelude::*, Context, Subscription};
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

    /// The newest PM thread.
    fn newest_pm(&self) -> Option<&PlanningConversation> {
        self.conversations()
            .iter()
            .find(|c| !c.is_breakout() && !c.is_external())
    }

    /// The newest PM thread, else the newest conversation, as the web picks.
    pub(super) fn default_conversation(&self) -> Option<String> {
        self.newest_pm()
            .or_else(|| self.conversations().first())
            .map(|c| c.id.clone())
    }

    /// The PM thread a breakout hangs from, else the newest one.
    fn breakout_parent(&self, breakout: &str) -> Option<PlanningConversation> {
        self.overview
            .iter()
            .flat_map(|o| &o.breakouts)
            .find(|b| b.conversation_id == breakout)
            .and_then(|b| self.conversation(&b.parent_conversation_id))
            .or_else(|| self.newest_pm())
            .cloned()
    }

    /// Open `id`. A breakout opens as a thread inside its PM thread, which
    /// stays the conversation of every other tab; a PM or external thread
    /// replaces the screen's conversation and closes any open breakout.
    pub(super) fn select(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversation(&id).cloned() else {
            return;
        };
        let changed = if conversation.is_breakout() {
            let parent = self
                .breakout_parent(&conversation.id)
                .is_some_and(|parent| self.fill(false, parent, cx));
            self.fill(true, conversation, cx) || parent
        } else {
            let closed = self.close_thread();
            self.fill(false, conversation, cx) || closed
        };
        if !changed {
            return;
        }
        if let Some(project) = &self.project {
            self.remembered.insert(project.clone(), id);
        }
        self.sync_references(cx);
        self.write_error = None;
        self.sync_transcript(cx);
        self.load_tab(cx);
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    /// Close the open breakout thread; true when one was open.
    pub(super) fn close_thread(&mut self) -> bool {
        self._thread_subs.clear();
        self.thread.take().is_some()
    }

    /// Put `conversation` in the breakout slot (`thread`) or the PM one.
    /// False when that slot already holds it; only its record is refreshed.
    fn fill(&mut self, thread: bool, conversation: PlanningConversation, cx: &mut Context<Self>) -> bool {
        let slot = if thread { &mut self.thread } else { &mut self.chat };
        if let Some((current, _)) = slot {
            if current.id == conversation.id {
                *current = conversation;
                return false;
            }
        }
        let (chat, subs) = self.chat_for(&conversation, cx);
        if thread {
            self.thread = Some((conversation, chat));
            self._thread_subs = subs;
        } else {
            self.chat = Some((conversation, chat));
            self._chat_subs = subs;
        }
        true
    }

    /// A chat over `conversation`, with what the screen does on its intents
    /// and sends.
    fn chat_for(
        &self,
        conversation: &PlanningConversation,
        cx: &mut Context<Self>,
    ) -> (super::Chat, Vec<Subscription>) {
        let backend = Arc::new(PlanningBackend::new(conversation.clone()));
        let client = self.client.clone();
        let source = cx.new(|cx| ApiChatSource::new(client, backend, cx));
        let intents = cx.subscribe(&source, |this, _, intent: &ChatIntent, cx| {
            match PlanningTarget::parse(&intent.target) {
                Some(PlanningTarget::Breakout { conversation_id }) => {
                    this.open_conversation(conversation_id, cx);
                }
                Some(PlanningTarget::WorkingSession { session_id }) => {
                    this.open_refinement(session_id, cx);
                }
                Some(PlanningTarget::Memory { memory_id }) => {
                    this.set_tab(PlanningTab::Memory, cx);
                    this.open_memory(memory_id, cx);
                }
                _ => {}
            }
        });
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        let sent = cx.subscribe(&chat, |this, _, _: &ChatEvent, cx| {
            // The message carried the references; they are spent.
            this.clear_references(cx);
        });
        (chat, vec![intents, sent])
    }

    /// Switch to a conversation and show it: a breakout on the Breakouts
    /// tab, as that tab's subview, a PM thread on the Conversation tab.
    pub(super) fn open_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        let breakout = self.conversation(&id).is_some_and(|c| c.is_breakout());
        self.select(id, cx);
        self.set_tab(Self::tab_for(breakout), cx);
    }

    /// The tab a conversation lives on.
    fn tab_for(breakout: bool) -> PlanningTab {
        if breakout {
            PlanningTab::Breakouts
        } else {
            PlanningTab::Conversation
        }
    }

    /// Close the open breakout and go back to the Breakouts list.
    pub(super) fn back_to_breakouts(&mut self, cx: &mut Context<Self>) {
        if self.close_thread() {
            if let Some(project) = &self.project {
                if let Some((pm, _)) = &self.chat {
                    self.remembered.insert(project.clone(), pm.id.clone());
                }
            }
            cx.emit(ScreenEvent::Changed);
        }
        self.set_tab(PlanningTab::Breakouts, cx);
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
                if result.is_ok() {
                    this.breakout_title.update(cx, |input, cx| input.clear(cx));
                    this.breakout_problem
                        .update(cx, |input, cx| input.clear(cx));
                }
                this.finish_breakout(result, cx);
            },
        );
    }

    /// The PM thread a refinement session hangs from: the open one (the
    /// parent of an open breakout), else the newest PM thread.
    fn pm_thread_id(&self) -> Option<String> {
        let (conversation, _) = self.chat.as_ref()?;
        if conversation.is_external() {
            self.newest_pm().map(|c| c.id.clone())
        } else {
            Some(conversation.id.clone())
        }
    }

    /// Start a refinement working session for `note_ids` and open it. The
    /// session is a breakout, so the list, history and run states are the
    /// breakout surface's own; starting creates no ticket.
    pub(super) fn start_refinement(&mut self, note_ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(parent) = self.pm_thread_id() else {
            return;
        };
        if note_ids.is_empty() || self.busy.is_some() {
            return;
        }
        self.busy = Some(Busy::Refinement);
        self.write_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_start_refinement(&parent, &note_ids),
            |this, result, cx| this.finish_breakout(result, cx),
        );
    }

    /// Open an existing refinement session on its working surface. An inline
    /// session is moved into a breakout with its drafts and revisions; the
    /// screen then lands on that breakout.
    pub(super) fn open_refinement(&mut self, session_id: String, cx: &mut Context<Self>) {
        let Some((conversation, _)) = &self.chat else {
            return;
        };
        if self.busy.is_some() {
            return;
        }
        let parent = conversation.id.clone();
        self.busy = Some(Busy::Refinement);
        self.write_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_open_refinement(&parent, &session_id),
            |this, result, cx| this.finish_breakout(result, cx),
        );
    }

    /// Land on a newly opened breakout, or show why it could not open.
    fn finish_breakout(&mut self, result: ApiResult<PlanningBreakout>, cx: &mut Context<Self>) {
        self.busy = None;
        match result {
            Ok(breakout) => {
                self.breakout_dialog = false;
                self.want = Some(breakout.conversation_id);
                self.tab = Self::tab_for(true);
                self.load(cx);
                cx.emit(ScreenEvent::Changed);
            }
            Err(error) => self.write_error = Some(error.message()),
        }
        cx.notify();
    }
}
