//! Run a playbook step on this machine, in a workstream's checkout, and keep
//! what it prints so a client can follow it. The command is the playbook's,
//! run without a shell; nothing a client sends is ever executed. Port of
//! `apps/api/src/domain/step-runs.ts`; the runs live in this process, so this
//! server alone answers for them.
//!
//! Offsets and the buffer's cap count UTF-16 units, as the TypeScript string
//! did, so a client's `after` lands on the same character.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_contracts::js;
use indexmap::IndexMap;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::domain::ids::random_uuid;

const MAX_BUFFER_UNITS: usize = 200_000;
const MAX_FINISHED: usize = 40;
const KILL_AFTER: Duration = Duration::from_secs(2);

pub struct StepRunInput {
    pub workstream_id: String,
    pub step_id: String,
    pub argv: Vec<String>,
    pub command: String,
    pub cwd: String,
}

struct Run {
    id: String,
    workstream_id: String,
    step_id: String,
    command: String,
    directory: String,
    status: &'static str,
    exit_code: Option<i32>,
    started_at: String,
    /// The process group's leader while the command runs.
    pid: Option<u32>,
    buffer: Vec<u16>,
    /// Units dropped from the front of `buffer`, so offsets stay absolute.
    dropped: usize,
}

impl Run {
    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "workstreamId": self.workstream_id,
            "stepId": self.step_id,
            "command": self.command,
            "directory": self.directory,
            "status": self.status,
            "exitCode": self.exit_code,
            "startedAt": self.started_at,
        })
    }

    fn receive(&mut self, data: &str) {
        if data.is_empty() {
            return;
        }
        self.buffer.extend(data.encode_utf16());
        if self.buffer.len() > MAX_BUFFER_UNITS {
            let cut = self.buffer.len() - MAX_BUFFER_UNITS;
            self.buffer.drain(..cut);
            self.dropped += cut;
        }
    }
}

#[derive(Default)]
pub struct StepRuns {
    runs: Mutex<IndexMap<String, Run>>,
}

/// Node's `StringDecoder("utf8")`: a sequence split across chunks waits for its
/// rest; an invalid one reads as U+FFFD.
#[derive(Default)]
struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    fn write(&mut self, chunk: &[u8]) -> String {
        self.pending.extend_from_slice(chunk);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(text) => {
                    out.push_str(text);
                    self.pending.clear();
                    return out;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    out.push_str(std::str::from_utf8(&self.pending[..valid]).unwrap_or_default());
                    match err.error_len() {
                        Some(len) => {
                            out.push('\u{FFFD}');
                            self.pending.drain(..valid + len);
                        }
                        None => {
                            self.pending.drain(..valid);
                            return out;
                        }
                    }
                }
            }
        }
    }

    fn end(&mut self) -> String {
        let incomplete = !self.pending.is_empty();
        self.pending.clear();
        if incomplete { "\u{FFFD}".into() } else { String::new() }
    }
}

/// How Node names a spawn failure: `spawn <file> <ERRNO>`.
fn spawn_error(program: &str, err: &std::io::Error) -> String {
    let code = match err.raw_os_error() {
        Some(libc::ENOENT) => "ENOENT".to_string(),
        Some(libc::EACCES) => "EACCES".to_string(),
        Some(libc::ENOTDIR) => "ENOTDIR".to_string(),
        Some(libc::EPERM) => "EPERM".to_string(),
        Some(libc::ENOEXEC) => "ENOEXEC".to_string(),
        Some(libc::E2BIG) => "E2BIG".to_string(),
        Some(libc::ELOOP) => "ELOOP".to_string(),
        Some(libc::ENAMETOOLONG) => "ENAMETOOLONG".to_string(),
        Some(libc::EAGAIN) => "EAGAIN".to_string(),
        Some(libc::EMFILE) => "EMFILE".to_string(),
        _ => return format!("spawn {program} {err}"),
    };
    format!("spawn {program} {code}")
}

fn signal_name(signal: i32) -> String {
    match signal {
        libc::SIGHUP => "SIGHUP".into(),
        libc::SIGINT => "SIGINT".into(),
        libc::SIGQUIT => "SIGQUIT".into(),
        libc::SIGABRT => "SIGABRT".into(),
        libc::SIGKILL => "SIGKILL".into(),
        libc::SIGSEGV => "SIGSEGV".into(),
        libc::SIGPIPE => "SIGPIPE".into(),
        libc::SIGALRM => "SIGALRM".into(),
        libc::SIGTERM => "SIGTERM".into(),
        libc::SIGUSR1 => "SIGUSR1".into(),
        libc::SIGUSR2 => "SIGUSR2".into(),
        other => format!("SIG{other}"),
    }
}

/// The whole group, so stopping a step also stops what the command started.
fn signal_group(pid: u32, signal: i32) {
    // SAFETY: plain signal delivery to a process group this server started; a gone group is ignored.
    unsafe {
        libc::kill(-(pid as i32), signal);
    }
}

fn random_id() -> String {
    format!("step_{}", &random_uuid().replace('-', "")[..16])
}

impl StepRuns {
    fn runs(&self) -> std::sync::MutexGuard<'_, IndexMap<String, Run>> {
        self.runs.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn with_run(&self, id: &str, change: impl FnOnce(&mut Run)) {
        if let Some(run) = self.runs().get_mut(id) {
            change(run);
        }
    }

    pub fn start(self: &Arc<Self>, input: StepRunInput) -> Value {
        let id = random_id();
        let mut run = Run {
            id: id.clone(),
            workstream_id: input.workstream_id,
            step_id: input.step_id,
            command: input.command.clone(),
            directory: input.cwd.clone(),
            status: "running",
            exit_code: None,
            started_at: js::now_iso(),
            pid: None,
            buffer: Vec::new(),
            dropped: 0,
        };
        run.receive(&format!("$ {}\n", input.command));
        let Some((program, args)) = input.argv.split_first() else {
            run.receive("This step has no command to run.\n");
            run.status = "error";
            let view = run.view();
            self.runs().insert(id, run);
            return view;
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .current_dir(&input.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("FORCE_COLOR", "0")
            .env("NO_COLOR", "1")
            .process_group(0);
        let spawned = command.spawn();
        // Node reports a failed spawn after `start` answered, so the answer still says `running`.
        let view = run.view();
        let mut child = match spawned {
            Ok(child) => child,
            Err(err) => {
                run.receive(&format!("Could not start: {}\n", spawn_error(program, &err)));
                run.status = "error";
                self.runs().insert(id, run);
                return view;
            }
        };
        run.pid = child.id();
        self.runs().insert(id.clone(), run);
        let stdout = child.stdout.take().map(|out| self.clone().pump(id.clone(), out));
        let stderr = child.stderr.take().map(|err| self.clone().pump(id.clone(), err));
        let runs = self.clone();
        crate::profile_scope::spawn(async move {
            let out_rest = match stdout {
                Some(task) => task.await.unwrap_or_default(),
                None => String::new(),
            };
            let err_rest = match stderr {
                Some(task) => task.await.unwrap_or_default(),
                None => String::new(),
            };
            let status = child.wait().await;
            runs.closed(&id, &(out_rest + &err_rest), status.ok());
        });
        view
    }

    /// Copy one pipe into the run's buffer; answers what its decoder still held.
    fn pump<R: AsyncRead + Unpin + Send + 'static>(self: Arc<Self>, id: String, mut pipe: R) -> tokio::task::JoinHandle<String> {
        crate::profile_scope::spawn(async move {
            let mut decoder = Utf8Stream::default();
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                match pipe.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let text = decoder.write(&chunk[..read]);
                        self.with_run(&id, |run| run.receive(&text));
                    }
                }
            }
            decoder.end()
        })
    }

    fn closed(&self, id: &str, rest: &str, status: Option<std::process::ExitStatus>) {
        use std::os::unix::process::ExitStatusExt;
        let mut runs = self.runs();
        let Some(run) = runs.get_mut(id) else { return };
        run.receive(rest);
        run.pid = None;
        if run.status == "error" {
            return;
        }
        let code = status.and_then(|status| status.code());
        let signal = status.and_then(|status| status.signal()).map(signal_name);
        run.exit_code = code;
        if run.status == "stopping" {
            run.status = "stopped";
            let by = signal.map(|name| format!(" · {name}")).unwrap_or_default();
            run.receive(&format!("Stopped by you{by}\n"));
        } else {
            run.status = if code == Some(0) { "passed" } else { "failed" };
        }
        let finished: Vec<String> = runs.values().filter(|run| run.pid.is_none()).map(|run| run.id.clone()).collect();
        for id in finished.iter().take(finished.len().saturating_sub(MAX_FINISHED)) {
            runs.shift_remove(id);
        }
    }

    /// The output from absolute offset `after`, and the offset to ask for next.
    pub fn read(&self, id: &str, after: usize) -> Option<Value> {
        let runs = self.runs();
        let run = runs.get(id)?;
        let start = after.saturating_sub(run.dropped).min(run.buffer.len());
        Some(json!({
            "run": run.view(),
            "output": String::from_utf16_lossy(&run.buffer[start..]),
            "next": run.dropped + run.buffer.len(),
        }))
    }

    /// Ask a running step to stop; a step that ignores it is killed.
    pub fn stop(self: &Arc<Self>, id: &str) -> Option<Value> {
        let mut runs = self.runs();
        let run = runs.get_mut(id)?;
        if let (Some(pid), "running") = (run.pid, run.status) {
            run.status = "stopping";
            signal_group(pid, libc::SIGTERM);
            let (runs, id) = (self.clone(), id.to_string());
            crate::profile_scope::spawn(async move {
                tokio::time::sleep(KILL_AFTER).await;
                if runs.runs().get(&id).is_some_and(|run| run.pid == Some(pid)) {
                    signal_group(pid, libc::SIGKILL);
                }
            });
        }
        Some(run.view())
    }

    /// Stop every running step, as the server stops.
    pub fn close_all(self: &Arc<Self>) {
        let ids: Vec<String> = self.runs().keys().cloned().collect();
        for id in ids {
            self.stop(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_split_across_chunks_waits_for_its_rest() {
        let mut decoder = Utf8Stream::default();
        let bytes = "é·".as_bytes();
        assert_eq!(decoder.write(&bytes[..1]), "");
        assert_eq!(decoder.write(&bytes[1..2]), "é");
        assert_eq!(decoder.write(&[0xff, b'a']), "\u{FFFD}a");
        assert_eq!(decoder.write(&bytes[2..3]), "");
        assert_eq!(decoder.end(), "\u{FFFD}");
    }

    #[test]
    fn a_spawn_failure_reads_as_node_names_it() {
        let missing = std::io::Error::from_raw_os_error(libc::ENOENT);
        assert_eq!(spawn_error("nope", &missing), "spawn nope ENOENT");
    }

    #[tokio::test]
    async fn output_pages_from_an_offset_and_the_buffer_keeps_only_its_tail() {
        let runs = Arc::new(StepRuns::default());
        let mut run = Run {
            id: "step_1".into(),
            workstream_id: "ws".into(),
            step_id: "test".into(),
            command: "x".into(),
            directory: ".".into(),
            status: "passed",
            exit_code: Some(0),
            started_at: String::new(),
            pid: None,
            buffer: Vec::new(),
            dropped: 0,
        };
        run.receive(&"a".repeat(MAX_BUFFER_UNITS));
        run.receive("bc");
        runs.runs().insert("step_1".into(), run);
        let read = runs.read("step_1", MAX_BUFFER_UNITS + 1).unwrap();
        assert_eq!(read["output"], "c");
        assert_eq!(read["next"], MAX_BUFFER_UNITS + 2);
        assert_eq!(runs.read("step_1", 0).unwrap()["output"].as_str().unwrap().len(), MAX_BUFFER_UNITS);
        assert_eq!(runs.read("step_1", 10 * MAX_BUFFER_UNITS).unwrap()["output"], "");
        assert!(runs.read("step_2", 0).is_none());
    }
}
