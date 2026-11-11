//! The chat's write state: one write at a time, its outcome inline, and never
//! an optimistic success. The result of a write arrives over the stream; this
//! only tracks the request.

/// A write's result: the server's confirmation note, or why it refused.
pub type Outcome = Result<Option<String>, String>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteState {
    pending: Option<String>,
    error: Option<String>,
    note: Option<String>,
}

impl WriteState {
    /// Start the write named `key`. False (and nothing changes) while another
    /// write is in flight.
    pub fn begin(&mut self, key: impl Into<String>) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.pending = Some(key.into());
        self.error = None;
        self.note = None;
        true
    }

    pub fn finish(&mut self, outcome: &Outcome) {
        self.pending = None;
        match outcome {
            Ok(note) => self.note = note.clone(),
            Err(error) => self.error = Some(error.clone()),
        }
    }

    /// Show a refusal that never reached the server.
    pub fn refuse(&mut self, error: impl Into<String>) {
        self.error = Some(error.into());
        self.note = None;
    }

    pub fn clear_error(&mut self) {
        self.error = None;
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn is_pending(&self, key: &str) -> bool {
        self.pending.as_deref() == Some(key)
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }
}

/// The write key for a decision on `target` (an approval, a run…).
pub fn decide_key(target: &str, decision: &str) -> String {
    format!("decide:{target}:{decision}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_write_at_a_time() {
        let mut write = WriteState::default();
        assert!(write.begin("send"));
        assert!(write.busy() && write.is_pending("send"));
        assert!(!write.begin("send-now"));
        assert!(write.is_pending("send"));
    }

    #[test]
    fn success_shows_the_note_and_refusal_the_error() {
        let mut write = WriteState::default();
        write.begin("send");
        write.finish(&Ok(Some("Queued".into())));
        assert!(!write.busy());
        assert_eq!((write.note(), write.error()), (Some("Queued"), None));

        write.begin(decide_key("apv_1", "approve"));
        assert_eq!(write.note(), None, "a new write clears the last outcome");
        write.finish(&Err("Already resolved".into()));
        assert_eq!(
            (write.note(), write.error()),
            (None, Some("Already resolved"))
        );
        assert!(write.begin("send"));
        assert_eq!(write.error(), None);
    }

    #[test]
    fn a_local_refusal_does_not_start_a_write() {
        let mut write = WriteState::default();
        write.refuse("Wait for the current turn to finish.");
        assert!(!write.busy());
        assert_eq!(write.error(), Some("Wait for the current turn to finish."));
    }
}
