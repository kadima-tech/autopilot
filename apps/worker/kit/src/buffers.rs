//! Bounded buffers for harness process output.
//!
//! Harnesses are external programs. A watch mode, a progress bar or a verbose
//! logger can produce output far faster than a person can read, and a harness
//! that never prints a newline could otherwise grow one string until the
//! worker runs out of memory. The turn only needs the tail of stderr for an
//! error message and newline-delimited stdout for events, so both are capped.

pub const MAX_STDERR_CHARS: usize = 64 * 1024;
pub const MAX_STDOUT_LINE_CHARS: usize = 4 * 1024 * 1024;

const TRUNCATED_PREFIX: &str = "… [earlier output truncated] …\n";

/// Keep the newest part of a stderr stream, with a marker when it was cut.
pub fn append_tail(current: &mut String, chunk: &str, max: usize) {
    current.push_str(chunk);
    if current.len() <= max {
        return;
    }
    let body = max.saturating_sub(TRUNCATED_PREFIX.len());
    let mut start = current.len() - body;
    while !current.is_char_boundary(start) {
        start += 1;
    }
    *current = format!("{TRUNCATED_PREFIX}{}", &current[start..]);
}

/// Splits a byte stream into lines, holding the unterminated remainder.
///
/// A pathologically long line is emitted once, truncated, instead of being
/// held forever; the adapter's JSON parser simply rejects it.
#[derive(Default)]
pub struct LineBuffer {
    pending: Vec<u8>,
    max: usize,
}

impl LineBuffer {
    pub fn new() -> Self {
        Self { pending: Vec::new(), max: MAX_STDOUT_LINE_CHARS }
    }

    pub fn with_max(max: usize) -> Self {
        Self { pending: Vec::new(), max }
    }

    /// Add a chunk and call `on_line` for every complete, non-blank line.
    pub fn push(&mut self, chunk: &[u8], on_line: &mut dyn FnMut(&str)) {
        self.pending.extend_from_slice(chunk);
        let mut start = 0;
        while let Some(offset) = self.pending[start..].iter().position(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(&self.pending[start..start + offset]);
            if !line.trim().is_empty() {
                on_line(&line);
            }
            start += offset + 1;
        }
        self.pending.drain(..start);
        if self.pending.len() > self.max {
            let head = String::from_utf8_lossy(&self.pending[..self.max]).into_owned();
            on_line(&format!("{head}\n… [output line truncated]"));
            self.pending.clear();
        }
    }

    /// The unterminated last line, when it holds anything.
    pub fn finish(&mut self, on_line: &mut dyn FnMut(&str)) {
        let rest = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        if !rest.trim().is_empty() {
            on_line(&rest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_keeps_its_tail() {
        let mut text = String::new();
        append_tail(&mut text, "abc", 10);
        assert_eq!(text, "abc");
        let mut long = String::new();
        append_tail(&mut long, &"x".repeat(200), 100);
        assert!(long.starts_with(TRUNCATED_PREFIX));
        assert!(long.len() <= 100);
    }

    #[test]
    fn lines_split_and_cap() {
        let mut lines = Vec::new();
        let mut buffer = LineBuffer::with_max(8);
        buffer.push(b"one\ntw", &mut |line| lines.push(line.to_owned()));
        buffer.push(b"o\n\n", &mut |line| lines.push(line.to_owned()));
        assert_eq!(lines, ["one", "two"]);
        buffer.push(b"0123456789", &mut |line| lines.push(line.to_owned()));
        assert_eq!(lines[2], "01234567\n… [output line truncated]");
        buffer.push(b"tail", &mut |line| lines.push(line.to_owned()));
        buffer.finish(&mut |line| lines.push(line.to_owned()));
        assert_eq!(lines[3], "tail");
    }
}
