use super::{Busy, PlanningScreen};
use autopilot_chat::{chat_view, ApiChatSource, ChatEvent, ChatIntent, ChatSource};
use autopilot_kit::evidence;
use autopilot_kit::planning_chat::PlanningBackend;
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::ApiResult;
use autopilot_shared::planning::{
    autonomy_settings, PlanningBreakout, PlanningConversation, PlanningTab, PlanningTarget,
};
use gpui::{prelude::*, Context, Entity, Subscription};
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

    fn newest_pm(&self) -> Option<&PlanningConversation> {
        self.conversations()
            .iter()
            .find(|c| !c.is_breakout() && !c.is_external())
    }

    pub(super) fn default_conversation(&self) -> Option<String> {
        self.newest_pm()
            .or_else(|| self.conversations().first())
            .map(|c| c.id.clone())
    }

    fn breakout_parent(&self, breakout: &str) -> Option<PlanningConversation> {
        self.overview
            .iter()
            .flat_map(|o| &o.breakouts)
            .find(|b| b.conversation_id == breakout)
            .and_then(|b| self.conversation(&b.parent_conversation_id))
            .or_else(|| self.newest_pm())
            .cloned()
    }

    /// The evidence tiles and started cards of the open conversations show work that changes on its own.
    pub(super) fn work_changed(&mut self, workstream: &str, cx: &mut Context<Self>) {
        if self.sources_with_work(Some(workstream), cx).is_empty() {
            return;
        }
        screen::within_a_second(self, |this| &mut this.work_due, cx, |this, cx| {
            for source in this.sources_with_work(None, cx) {
                source.update(cx, |source, cx| source.refresh(cx));
            }
        });
    }

    fn sources_with_work(&self, workstream: Option<&str>, cx: &Context<Self>) -> Vec<Entity<ApiChatSource>> {
        let shows = |source: &Entity<ApiChatSource>| {
            let shown = evidence::shown_work(&source.read(cx).view().entries);
            workstream.map_or(!shown.is_empty(), |id| shown.iter().any(|other| other == id))
        };
        self.chat.iter().chain(&self.thread).map(|(_, chat)| chat.read(cx).source().clone()).filter(shows).collect()
    }

    pub(super) fn read_shown_ci(&self, cx: &mut Context<Self>) {
        let Some((_, chat)) = self.shown().filter(|_| self.tab.keeps_composer()) else {
            return;
        };
        for id in evidence::unsettled_ci(&chat.read(cx).source().read(cx).view().entries) {
            screen::fetch(&self.client, cx, move |client| client.branch_ci(&id), |_, _, _| {});
        }
    }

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

    pub(super) fn close_thread(&mut self) -> bool {
        self._thread_subs.clear();
        self.update_pm = None;
        self.thread.take().is_some()
    }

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
            this.clear_references(cx);
        });
        (chat, vec![intents, sent])
    }

    pub(super) fn open_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        let breakout = self.conversation(&id).is_some_and(|c| c.is_breakout());
        self.select(id, cx);
        self.set_tab(Self::tab_for(breakout), cx);
    }

    fn tab_for(breakout: bool) -> PlanningTab {
        if breakout {
            PlanningTab::Breakouts
        } else {
            PlanningTab::Conversation
        }
    }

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

    fn pm_thread_id(&self) -> Option<String> {
        let (conversation, _) = self.chat.as_ref()?;
        if conversation.is_external() {
            self.newest_pm().map(|c| c.id.clone())
        } else {
            Some(conversation.id.clone())
        }
    }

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
