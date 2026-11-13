//! The one composer keymap and its rules, a port of the web's
//! `chat/keymap.ts` and `ChatComposer.tsx`: Enter sends (or queues behind a
//! running turn), Shift+Enter inserts a newline, ⌘Enter sends now,
//! interrupting the turn where the spec allows. The text field already drops
//! an Enter that commits an IME composition.

use autopilot_shared::chat::ComposerSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Running,
    Locked,
}

impl Phase {
    pub fn of(running: bool, locked: bool) -> Self {
        if locked {
            Phase::Locked
        } else if running {
            Phase::Running
        } else {
            Phase::Idle
        }
    }
}

/// How a message is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    /// Nothing is running: start a turn.
    Send,
    /// Delivered when the running turn ends.
    Queue,
    /// Stop the running turn and apply this message now.
    Interrupt,
}

impl SendMode {
    pub fn interrupts(self) -> bool {
        self == SendMode::Interrupt
    }

    /// The write key the composer's pending state is tracked under.
    pub fn key(self) -> &'static str {
        match self {
            SendMode::Interrupt => "send-now",
            SendMode::Send | SendMode::Queue => "send",
        }
    }
}

/// What the composer may do in `phase` under `spec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    pub phase: Phase,
    pub can_queue: bool,
    pub can_interrupt: bool,
    pub can_stop: bool,
}

impl Rules {
    pub fn new(spec: &ComposerSpec, phase: Phase) -> Self {
        let running = phase == Phase::Running;
        Self {
            phase,
            can_queue: running && spec.queue_while_running,
            can_interrupt: running && spec.interrupt,
            can_stop: running && spec.stop,
        }
    }

    /// Whether a send is possible at all with this draft.
    pub fn sendable(&self, has_text: bool, pending: bool) -> bool {
        has_text
            && !pending
            && match self.phase {
                Phase::Locked => false,
                Phase::Idle => true,
                Phase::Running => self.can_queue || self.can_interrupt,
            }
    }

    /// The delivery for Enter (`now == false`) or ⌘Enter, or `None` when that
    /// key does nothing right now.
    pub fn submit(&self, now: bool) -> Option<SendMode> {
        match self.phase {
            Phase::Locked => None,
            Phase::Idle => Some(SendMode::Send),
            Phase::Running if now && self.can_interrupt => Some(SendMode::Interrupt),
            Phase::Running if self.can_queue => Some(SendMode::Queue),
            Phase::Running => None,
        }
    }

    /// `composerKeyHint`. Empty while locked.
    pub fn hint(&self) -> String {
        if self.phase == Phase::Locked {
            return String::new();
        }
        let send = if self.can_queue {
            "↵ queue"
        } else {
            "↵ send"
        };
        if self.can_interrupt {
            format!("{send} · ⇧↵ new line · ⌘↵ send now")
        } else {
            format!("{send} · ⇧↵ new line")
        }
    }

    pub fn primary_label(&self, sending: bool) -> &'static str {
        if sending {
            "Sending…"
        } else if self.can_queue {
            "Queue"
        } else {
            "Send"
        }
    }

    /// The Send/Queue button shows unless Stop replaces it.
    pub fn shows_primary(&self) -> bool {
        self.phase != Phase::Running || self.can_queue || !self.can_stop
    }
}

/// The web's `hasContent`: text, or images where the spec takes them.
pub fn has_content(draft: &str, spec: &ComposerSpec, images: usize) -> bool {
    !draft.trim().is_empty() || (spec.attachments && images > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::chat::workstream_composer;

    #[test]
    fn images_alone_are_content_only_where_the_spec_takes_them() {
        let workstream = workstream_composer();
        assert!(has_content("", &workstream, 1));
        assert!(has_content(" hi ", &workstream, 0));
        assert!(!has_content("  ", &workstream, 0));
        let text_only = ComposerSpec {
            attachments: false,
            ..workstream
        };
        assert!(!has_content("", &text_only, 2));
    }

    fn planning() -> ComposerSpec {
        ComposerSpec {
            queue_while_running: false,
            interrupt: false,
            stop: true,
            ..workstream_composer()
        }
    }

    #[test]
    fn enter_sends_when_idle_and_queues_behind_a_running_turn() {
        let spec = workstream_composer();
        assert_eq!(
            Rules::new(&spec, Phase::Idle).submit(false),
            Some(SendMode::Send)
        );
        assert_eq!(
            Rules::new(&spec, Phase::Idle).submit(true),
            Some(SendMode::Send)
        );
        let running = Rules::new(&spec, Phase::Running);
        assert_eq!(running.submit(false), Some(SendMode::Queue));
        assert_eq!(running.submit(true), Some(SendMode::Interrupt));
        assert_eq!(Rules::new(&spec, Phase::Locked).submit(false), None);
    }

    #[test]
    fn a_surface_without_queue_or_interrupt_waits_for_the_turn() {
        let running = Rules::new(&planning(), Phase::Running);
        assert_eq!(running.submit(false), None);
        assert_eq!(running.submit(true), None);
        assert!(!running.sendable(true, false));
        assert!(running.can_stop);
        assert!(!running.shows_primary());
    }

    #[test]
    fn sending_needs_text_and_no_write_in_flight() {
        let idle = Rules::new(&workstream_composer(), Phase::Idle);
        assert!(idle.sendable(true, false));
        assert!(!idle.sendable(false, false));
        assert!(!idle.sendable(true, true));
        assert!(!Rules::new(&workstream_composer(), Phase::Locked).sendable(true, false));
    }

    #[test]
    fn the_hint_matches_the_web_composer() {
        let spec = workstream_composer();
        assert_eq!(
            Rules::new(&spec, Phase::Running).hint(),
            "↵ queue · ⇧↵ new line · ⌘↵ send now"
        );
        assert_eq!(
            Rules::new(&spec, Phase::Idle).hint(),
            "↵ send · ⇧↵ new line"
        );
        assert_eq!(
            Rules::new(&planning(), Phase::Running).hint(),
            "↵ send · ⇧↵ new line"
        );
        assert_eq!(Rules::new(&spec, Phase::Locked).hint(), "");
    }

    #[test]
    fn labels_follow_the_phase() {
        let spec = workstream_composer();
        assert_eq!(Rules::new(&spec, Phase::Idle).primary_label(false), "Send");
        assert_eq!(
            Rules::new(&spec, Phase::Running).primary_label(false),
            "Queue"
        );
        assert_eq!(
            Rules::new(&spec, Phase::Running).primary_label(true),
            "Sending…"
        );
        assert_eq!(SendMode::Interrupt.key(), "send-now");
        assert_eq!(SendMode::Queue.key(), "send");
        assert_eq!(Phase::of(true, true), Phase::Locked);
        assert_eq!(Phase::of(true, false), Phase::Running);
    }
}
