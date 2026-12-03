//! The integrated terminal's client side: the control plane's terminal
//! routes, the live output stream, a screen model for the shell's output and
//! the keys a shell expects.
//!
//! A terminal is a real shell the control plane owns (`apps/server` `domain/terminals.rs`):
//! in the Engineering view it works in the selected workstream's checkout, in
//! the Planning view in a repository's main-branch checkout. Output arrives
//! as Server-Sent Events, input and resizes are POSTed, so a dropped stream
//! never eats a keystroke and a reconnect replays the recent scrollback.

use crate::api::{ApiClient, ApiError, ApiResult};
use crate::stream::SseParser;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Scrollback the screen model keeps, in lines.
pub const SCROLLBACK_LINES: usize = 5_000;
/// The smallest grid the control plane accepts (`domain/terminals.rs` in `apps/server`).
const MIN_COLS: u16 = 20;
const MIN_ROWS: u16 = 6;

/// Where a shell works: a workstream's checkout, or a repository's
/// main-branch checkout (which no workstream's worktree shares).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TerminalScope {
    Workstream(String),
    Repository(String),
}

impl TerminalScope {
    fn path(&self) -> String {
        match self {
            Self::Workstream(id) => format!("/api/workstreams/{id}/terminals"),
            Self::Repository(id) => format!("/api/repositories/{id}/terminals"),
        }
    }
}

/// One shell, as the control plane lists it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TerminalInfo {
    pub id: String,
    pub name: String,
    pub cwd: String,
    /// `running` or `exited`.
    pub status: String,
    pub exit_code: Option<i64>,
    pub cols: i64,
    pub rows: i64,
}

impl TerminalInfo {
    pub fn exited(&self) -> bool {
        self.status == "exited"
    }
}

/// How a shell ended, in words.
pub fn exit_note(code: Option<i64>) -> String {
    match code {
        Some(0) | None => "The shell exited.".to_owned(),
        Some(code) => format!("The shell exited with status {code}."),
    }
}

impl ApiClient {
    /// The shells open in `scope`, oldest first.
    pub fn terminals(&self, scope: &TerminalScope) -> ApiResult<Vec<TerminalInfo>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct List {
            terminals: Vec<TerminalInfo>,
        }
        Ok(self.get_json::<List>(&scope.path())?.terminals)
    }

    /// Open a shell in `scope` at the given grid size.
    pub fn open_terminal(
        &self,
        scope: &TerminalScope,
        cols: u16,
        rows: u16,
    ) -> ApiResult<TerminalInfo> {
        let value = self.send_json(
            "POST",
            &scope.path(),
            json!({ "cols": cols, "rows": rows }),
        )?;
        value
            .get("terminal")
            .cloned()
            .and_then(|terminal| serde_json::from_value(terminal).ok())
            .ok_or_else(|| ApiError::Decode("the opened terminal has no id".to_owned()))
    }

    /// Type `data` into a running shell.
    pub fn terminal_input(&self, id: &str, data: &str) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/terminals/{id}/input"),
            json!({ "data": data }),
        )
        .map(drop)
    }

    pub fn terminal_resize(&self, id: &str, cols: u16, rows: u16) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/terminals/{id}/resize"),
            json!({ "cols": cols, "rows": rows }),
        )
        .map(drop)
    }

    /// End the shell and its process.
    pub fn close_terminal(&self, id: &str) -> ApiResult<()> {
        self.send_json("DELETE", &format!("/api/terminals/{id}"), json!({}))
            .map(drop)
    }
}

/// What the output stream tells the screen.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalUpdate {
    /// The recent output, replayed on every (re)connect.
    Snapshot { data: String, info: TerminalInfo },
    Output(String),
    Exit(Option<i64>),
    /// The stream dropped and will be retried.
    Lost(String),
}

impl TerminalUpdate {
    /// One SSE message of `/api/terminals/:id/output`.
    pub fn parse(data: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(data).ok()?;
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(match value.get("type")?.as_str()? {
            "snapshot" => Self::Snapshot {
                data: text("data").unwrap_or_default(),
                info: serde_json::from_value(value.get("terminal")?.clone()).ok()?,
            },
            "output" => Self::Output(text("data")?),
            "exit" => Self::Exit(value.get("code").and_then(Value::as_i64)),
            _ => return None,
        })
    }
}

/// A running output subscription. Stopping it ends the reader at its next
/// message or ping (the server pings every 20 s); closing the terminal ends
/// it at once.
pub struct TerminalStream {
    stop: Arc<AtomicBool>,
}

impl TerminalStream {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for TerminalStream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Follow the shell's output on a background thread. A dropped connection is
/// retried with backoff; the server replays the scrollback each time, so the
/// receiver starts a fresh screen on every [`TerminalUpdate::Snapshot`].
pub fn follow(
    client: &ApiClient,
    id: &str,
    mut on_update: impl FnMut(TerminalUpdate) + Send + 'static,
) -> TerminalStream {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let client = client.clone();
    let path = format!("/api/terminals/{id}/output");
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(60))
        .build();
    let spawned = std::thread::Builder::new()
        .name("autopilot-terminal".to_owned())
        .spawn(move || {
            let mut backoff = Duration::from_millis(500);
            while !stop_flag.load(Ordering::SeqCst) {
                let outcome = client
                    .request_on(&agent, "GET", &path)
                    .set("Accept", "text/event-stream")
                    .call();
                let lost = match outcome {
                    // The terminal is gone for good; nothing to retry.
                    Err(ureq::Error::Status(404, _)) => {
                        on_update(TerminalUpdate::Exit(None));
                        return;
                    }
                    Err(error) => error.to_string(),
                    Ok(response) => {
                        backoff = Duration::from_millis(500);
                        let mut parser = SseParser::default();
                        let mut ended = false;
                        for line in BufReader::new(response.into_reader()).lines() {
                            if stop_flag.load(Ordering::SeqCst) {
                                return;
                            }
                            let Ok(line) = line else { break };
                            let Some(frame) = parser.push_line(&line) else {
                                continue;
                            };
                            let Some(update) = TerminalUpdate::parse(&frame.data) else {
                                continue;
                            };
                            ended = matches!(update, TerminalUpdate::Exit(_));
                            on_update(update);
                            if ended {
                                break;
                            }
                        }
                        if ended {
                            return;
                        }
                        "the connection closed".to_owned()
                    }
                };
                if stop_flag.load(Ordering::SeqCst) {
                    return;
                }
                on_update(TerminalUpdate::Lost(lost));
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(5));
            }
        });
    // A thread that cannot start leaves a screen that never fills; say so.
    let _ = spawned;
    TerminalStream { stop }
}

/// What the user typed or resized, for the writer that sends it in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    Input(String),
    Resize(u16, u16),
}

/// Sends a shell's input and resizes on one thread, so keystrokes arrive in
/// the order they were typed and a burst becomes one request.
pub struct Writer {
    sender: std::sync::mpsc::Sender<Outgoing>,
}

impl Writer {
    pub fn start(client: &ApiClient, id: &str) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel::<Outgoing>();
        let client = client.clone();
        let id = id.to_owned();
        let _ = std::thread::Builder::new()
            .name("autopilot-terminal-input".to_owned())
            .spawn(move || {
                let mut next = receiver.recv().ok();
                while let Some(message) = next.take() {
                    match message {
                        Outgoing::Input(mut data) => {
                            while let Ok(more) = receiver.try_recv() {
                                match more {
                                    Outgoing::Input(more) => data.push_str(&more),
                                    other => {
                                        next = Some(other);
                                        break;
                                    }
                                }
                            }
                            let _ = client.terminal_input(&id, &data);
                        }
                        Outgoing::Resize(cols, rows) => {
                            let _ = client.terminal_resize(&id, cols, rows);
                        }
                    }
                    if next.is_none() {
                        next = receiver.recv().ok();
                    }
                }
            });
        Self { sender }
    }

    pub fn send(&self, message: Outgoing) {
        let _ = self.sender.send(message);
    }
}

/// A colour of the shell's output: the theme's own, or a fixed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Default,
    Rgb(u8, u8, u8),
}

/// A stretch of cells in one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub fg: Paint,
    pub bg: Paint,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Foreground and background are swapped (also how the cursor is drawn).
    pub inverse: bool,
}

/// What a screen shows now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub rows: Vec<Vec<Run>>,
    /// Lines scrolled back from the live screen; 0 is the live screen.
    pub scrolled: usize,
    /// Lines of history above the live screen.
    pub history: usize,
}

/// The shell's screen: a terminal emulator fed the raw output.
pub struct Screen {
    parser: vt100::Parser,
}

fn dimension(value: u16, min: u16) -> NonZeroU16 {
    NonZeroU16::new(value.max(min)).unwrap_or(NonZeroU16::MIN)
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            parser: vt100::Parser::new(
                dimension(rows, MIN_ROWS),
                dimension(cols, MIN_COLS),
                SCROLLBACK_LINES,
            ),
        }
    }

    pub fn feed(&mut self, data: &str) {
        self.parser.process(data.as_bytes());
    }

    /// Size in `(cols, rows)`.
    pub fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.parser.screen().size();
        (cols.get(), rows.get())
    }

    /// Resize to the viewport; false when it is already that size.
    pub fn resize(&mut self, cols: u16, rows: u16) -> bool {
        let (cols, rows) = (dimension(cols, MIN_COLS), dimension(rows, MIN_ROWS));
        if self.size() == (cols.get(), rows.get()) {
            return false;
        }
        self.parser.set_size(rows, cols);
        true
    }

    /// Scroll the history by `lines` (positive: back in time), clamped.
    pub fn scroll(&mut self, lines: isize) {
        let screen = self.parser.screen_mut();
        let target = (screen.scrollback() as isize + lines).max(0) as usize;
        screen.set_scrollback(target);
    }

    pub fn scroll_to_live(&mut self) {
        self.parser.screen_mut().set_scrollback(0);
    }

    /// The shell asked for application cursor keys (`ESC O A` for up).
    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    /// The shell asked to be told about pastes (`ESC [200~ … ESC [201~`).
    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    /// The full-screen program's own screen is up (no scrollback there).
    pub fn alternate(&self) -> bool {
        self.parser.screen().alternate_screen()
    }

    pub fn frame(&self) -> Frame {
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let cursor = (!screen.hide_cursor() && screen.scrollback() == 0)
            .then(|| screen.cursor_position());
        let mut frame_rows = Vec::with_capacity(rows.get() as usize);
        for row in 0..rows.get() {
            let mut runs: Vec<Run> = Vec::new();
            // Trailing blanks need no cells, unless the cursor sits in them.
            let mut last = (0..cols.get())
                .rev()
                .find(|col| {
                    screen.cell(row, *col).is_some_and(|cell| {
                        cell.has_contents() || cell.bgcolor() != vt100::Color::Default
                    })
                })
                .map_or(0, |col| col + 1);
            if let Some((cursor_row, cursor_col)) = cursor {
                if cursor_row == row {
                    last = last.max(cursor_col + 1);
                }
            }
            for col in 0..last.min(cols.get()) {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let at_cursor = cursor == Some((row, col));
                let text = if cell.has_contents() {
                    cell.contents()
                } else {
                    " "
                };
                let run = Run {
                    text: text.to_owned(),
                    fg: paint(cell.fgcolor()),
                    bg: paint(cell.bgcolor()),
                    bold: cell.bold(),
                    italic: cell.italic(),
                    underline: cell.underline(),
                    inverse: cell.inverse() != at_cursor,
                };
                match runs.last_mut() {
                    Some(prev) if same_style(prev, &run) => prev.text.push_str(&run.text),
                    _ => runs.push(run),
                }
            }
            frame_rows.push(runs);
        }
        Frame {
            rows: frame_rows,
            scrolled: screen.scrollback(),
            history: screen.scrollback_len(),
        }
    }

    /// The visible text, one line per row, for tests and copying.
    pub fn text(&self) -> String {
        self.parser.screen().contents()
    }
}

fn same_style(a: &Run, b: &Run) -> bool {
    (a.fg, a.bg, a.bold, a.italic, a.underline, a.inverse)
        == (b.fg, b.bg, b.bold, b.italic, b.underline, b.inverse)
}

fn paint(color: vt100::Color) -> Paint {
    match color {
        vt100::Color::Default => Paint::Default,
        vt100::Color::Rgb(r, g, b) => Paint::Rgb(r, g, b),
        vt100::Color::Idx(index) => {
            let (r, g, b) = indexed(index);
            Paint::Rgb(r, g, b)
        }
    }
}

/// xterm's 256-colour palette: the 16 ANSI colours, a 6×6×6 cube and a grey ramp.
fn indexed(index: u8) -> (u8, u8, u8) {
    const ANSI: [(u8, u8, u8); 16] = [
        (0x1d, 0x1f, 0x21),
        (0xcc, 0x66, 0x66),
        (0xb5, 0xbd, 0x68),
        (0xf0, 0xc6, 0x74),
        (0x81, 0xa2, 0xbe),
        (0xb2, 0x94, 0xbb),
        (0x8a, 0xbe, 0xb7),
        (0xc5, 0xc8, 0xc6),
        (0x66, 0x69, 0x6e),
        (0xd5, 0x4e, 0x53),
        (0xb9, 0xca, 0x4a),
        (0xe7, 0xc5, 0x47),
        (0x7a, 0xa6, 0xda),
        (0xc3, 0x97, 0xd8),
        (0x70, 0xc0, 0xb1),
        (0xea, 0xea, 0xea),
    ];
    match index {
        0..=15 => ANSI[index as usize],
        16..=231 => {
            let n = index - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (level(n / 36), level((n / 6) % 6), level(n % 6))
        }
        _ => {
            let grey = 8 + (index - 232) * 10;
            (grey, grey, grey)
        }
    }
}

/// A key press, as the window reports it.
#[derive(Debug, Clone, Default)]
pub struct KeyPress<'a> {
    /// The key's name: `a`, `enter`, `up`, `f5`.
    pub key: &'a str,
    /// The text the key types, when it types any.
    pub text: Option<&'a str>,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// Command (macOS) or Windows: the app's own shortcuts, never the shell's.
    pub platform: bool,
}

/// What a shell receives for `press`, or `None` when it is not for the shell.
/// `application_cursor` is the shell's own mode switch for the arrow keys.
pub fn encode_key(press: &KeyPress<'_>, application_cursor: bool) -> Option<String> {
    if press.platform {
        return None;
    }
    let arrow = |letter: char| {
        if press.control || press.alt || press.shift {
            let modifier = 1 + press.shift as u8 + 2 * press.alt as u8 + 4 * press.control as u8;
            format!("\x1b[1;{modifier}{letter}")
        } else if application_cursor {
            format!("\x1bO{letter}")
        } else {
            format!("\x1b[{letter}")
        }
    };
    let tilde = |code: u8| format!("\x1b[{code}~");
    let named = match press.key {
        "enter" => Some("\r".to_owned()),
        "tab" if press.shift => Some("\x1b[Z".to_owned()),
        "tab" => Some("\t".to_owned()),
        "escape" => Some("\x1b".to_owned()),
        "backspace" if press.alt => Some("\x1b\x7f".to_owned()),
        "backspace" => Some("\x7f".to_owned()),
        "delete" => Some(tilde(3)),
        "insert" => Some(tilde(2)),
        "pageup" => Some(tilde(5)),
        "pagedown" => Some(tilde(6)),
        "up" => Some(arrow('A')),
        "down" => Some(arrow('B')),
        "right" => Some(arrow('C')),
        "left" => Some(arrow('D')),
        "home" => Some(arrow('H')),
        "end" => Some(arrow('F')),
        "f1" => Some("\x1bOP".to_owned()),
        "f2" => Some("\x1bOQ".to_owned()),
        "f3" => Some("\x1bOR".to_owned()),
        "f4" => Some("\x1bOS".to_owned()),
        "f5" => Some(tilde(15)),
        "f6" => Some(tilde(17)),
        "f7" => Some(tilde(18)),
        "f8" => Some(tilde(19)),
        "f9" => Some(tilde(20)),
        "f10" => Some(tilde(21)),
        "f11" => Some(tilde(23)),
        "f12" => Some(tilde(24)),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if press.control {
        let mut chars = press.key.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else {
            return (press.key == "space").then(|| "\0".to_owned());
        };
        let byte = match ch.to_ascii_lowercase() {
            letter @ 'a'..='z' => letter as u8 - b'a' + 1,
            '@' | ' ' | '2' => 0,
            '[' | '3' => 0x1b,
            '\\' | '4' => 0x1c,
            ']' | '5' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '/' | '7' => 0x1f,
            '8' => 0x7f,
            _ => return None,
        };
        let sent = (byte as char).to_string();
        return Some(if press.alt { format!("\x1b{sent}") } else { sent });
    }
    if press.alt {
        // Option composes other characters on a Mac; the shell wants the key.
        let mut chars = press.key.chars();
        let key = match (chars.next(), chars.next()) {
            (Some(ch), None) if press.shift => ch.to_uppercase().collect::<String>(),
            (Some(ch), None) => ch.to_string(),
            _ if press.key == "space" => " ".to_owned(),
            _ => return None,
        };
        return Some(format!("\x1b{key}"));
    }
    match (press.key, press.text) {
        ("space", _) => Some(" ".to_owned()),
        (_, Some(text)) if !text.is_empty() => Some(text.to_owned()),
        _ => None,
    }
}

/// Pasted text, wrapped when the shell asked for bracketed paste. Line breaks
/// become the carriage returns a terminal sends for Enter.
pub fn encode_paste(text: &str, bracketed: bool) -> String {
    let body = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        format!("\x1b[200~{body}\x1b[201~")
    } else {
        body
    }
}

/// The grid that fits `width × height` pixels at the cell size given.
pub fn grid_for(width: f32, height: f32, cell_width: f32, cell_height: f32) -> (u16, u16) {
    if cell_width <= 0.0 || cell_height <= 0.0 {
        return (80, 24);
    }
    let cols = (width / cell_width).floor().clamp(MIN_COLS as f32, 400.0) as u16;
    let rows = (height / cell_height).floor().clamp(MIN_ROWS as f32, 200.0) as u16;
    (cols, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: &str) -> KeyPress<'_> {
        KeyPress {
            key,
            ..Default::default()
        }
    }

    #[test]
    fn plain_keys_type_their_text() {
        let a = KeyPress {
            key: "a",
            text: Some("a"),
            ..Default::default()
        };
        assert_eq!(encode_key(&a, false).as_deref(), Some("a"));
        let upper = KeyPress {
            key: "a",
            text: Some("A"),
            shift: true,
            ..Default::default()
        };
        assert_eq!(encode_key(&upper, false).as_deref(), Some("A"));
        assert_eq!(encode_key(&press("space"), false).as_deref(), Some(" "));
    }

    #[test]
    fn control_letters_are_control_codes() {
        let ctrl = |key| KeyPress {
            key,
            control: true,
            ..Default::default()
        };
        assert_eq!(encode_key(&ctrl("c"), false).as_deref(), Some("\x03"));
        assert_eq!(encode_key(&ctrl("d"), false).as_deref(), Some("\x04"));
        assert_eq!(encode_key(&ctrl("["), false).as_deref(), Some("\x1b"));
    }

    #[test]
    fn named_keys_follow_the_cursor_mode() {
        assert_eq!(encode_key(&press("up"), false).as_deref(), Some("\x1b[A"));
        assert_eq!(encode_key(&press("up"), true).as_deref(), Some("\x1bOA"));
        assert_eq!(encode_key(&press("enter"), false).as_deref(), Some("\r"));
        assert_eq!(encode_key(&press("backspace"), false).as_deref(), Some("\x7f"));
        let shift_tab = KeyPress {
            key: "tab",
            shift: true,
            ..Default::default()
        };
        assert_eq!(encode_key(&shift_tab, false).as_deref(), Some("\x1b[Z"));
        let alt_left = KeyPress {
            key: "left",
            alt: true,
            ..Default::default()
        };
        assert_eq!(encode_key(&alt_left, false).as_deref(), Some("\x1b[1;3D"));
    }

    #[test]
    fn app_shortcuts_and_bare_modifiers_are_not_for_the_shell() {
        let cmd_k = KeyPress {
            key: "k",
            text: Some("k"),
            platform: true,
            ..Default::default()
        };
        assert_eq!(encode_key(&cmd_k, false), None);
        assert_eq!(encode_key(&press("shift"), false), None);
    }

    #[test]
    fn alt_prefixes_escape() {
        let alt_b = KeyPress {
            key: "b",
            text: Some("b"),
            alt: true,
            ..Default::default()
        };
        assert_eq!(encode_key(&alt_b, false).as_deref(), Some("\x1bb"));
    }

    #[test]
    fn paste_is_bracketed_when_asked() {
        assert_eq!(encode_paste("a\nb", false), "a\rb");
        assert_eq!(encode_paste("ls", true), "\x1b[200~ls\x1b[201~");
    }

    #[test]
    fn output_messages_parse() {
        assert_eq!(
            TerminalUpdate::parse(r#"{"type":"output","data":"hi"}"#),
            Some(TerminalUpdate::Output("hi".to_owned()))
        );
        assert_eq!(
            TerminalUpdate::parse(r#"{"type":"exit","code":2}"#),
            Some(TerminalUpdate::Exit(Some(2)))
        );
        let snapshot = TerminalUpdate::parse(
            r#"{"type":"snapshot","data":"$ ","terminal":{"id":"term_1","status":"running","cols":100,"rows":30}}"#,
        );
        assert!(matches!(
            snapshot,
            Some(TerminalUpdate::Snapshot { ref data, ref info }) if data == "$ " && info.id == "term_1"
        ));
        assert_eq!(TerminalUpdate::parse(r#"{"type":"other"}"#), None);
    }

    #[test]
    fn screen_shows_output_with_colour_and_cursor() {
        let mut screen = Screen::new(40, 8);
        screen.feed("plain \x1b[31mred\x1b[0m\r\nnext");
        assert!(screen.text().starts_with("plain red\nnext"));
        let frame = screen.frame();
        assert_eq!(frame.rows.len(), 8);
        let first = &frame.rows[0];
        assert_eq!(first[0].text, "plain ");
        assert_eq!(first[1].text, "red");
        assert_ne!(first[1].fg, Paint::Default);
        // The cursor is drawn as an inverse cell after "next".
        let second = &frame.rows[1];
        assert!(second.last().is_some_and(|run| run.inverse));
    }

    #[test]
    fn screen_resizes_and_keeps_scrollback() {
        let mut screen = Screen::new(40, 6);
        for line in 0..20 {
            screen.feed(&format!("line {line}\r\n"));
        }
        assert!(!screen.resize(40, 6));
        assert!(screen.resize(60, 10));
        assert_eq!(screen.size(), (60, 10));
        screen.scroll(5);
        let frame = screen.frame();
        assert_eq!(frame.scrolled, 5);
        assert!(frame.history > 0);
        screen.scroll_to_live();
        assert_eq!(screen.frame().scrolled, 0);
    }

    #[test]
    fn grid_fits_the_viewport() {
        assert_eq!(grid_for(800.0, 400.0, 8.0, 16.0), (100, 25));
        assert_eq!(grid_for(10.0, 10.0, 8.0, 16.0), (20, 6));
        assert_eq!(grid_for(10.0, 10.0, 0.0, 16.0), (80, 24));
    }
}
