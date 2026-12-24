//! The run's side of a link.

use std::path::{Path, PathBuf};
use std::time::Duration;

use autopilot_contracts::reach::{ReachAnswer, ReachAsk, ReachCommand, TerminalSize};
use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;

use crate::files;
use crate::frames::{hear, receive, say, send, Frame, CHUNK};
use crate::mux::{Mux, Stream};

/// A stream can break a moment before the reason is known.
const REASON_WAIT: Duration = Duration::from_secs(2);

fn text(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// Opens a stream for this, or says why the other computer does not.
pub async fn ask(link: &Mux, ask: &ReachAsk) -> Result<(Stream, ReachAnswer), String> {
    let cut = |err: std::io::Error| if link.end.is_over() { link.end.why().to_owned() } else { err.to_string() };
    let mut stream = link.stream().await.map_err(cut)?;
    say(&mut stream, ask).await.map_err(cut)?;
    let answer: ReachAnswer = hear(&mut stream).await.map_err(cut)?;
    match answer.problem {
        Some(problem) => Err(problem),
        None => Ok((stream, answer)),
    }
}

pub struct Exec {
    pub command: ReachCommand,
    pub cwd: Option<String>,
    /// Gives the command a terminal of this size.
    pub terminal: Option<TerminalSize>,
}

/// Runs a command on the other computer and gives its exit code.
pub async fn exec(
    link: &Mux,
    exec: Exec,
    input: Option<impl AsyncRead + Unpin>,
    mut sizes: mpsc::Receiver<TerminalSize>,
    out: &mut (impl AsyncWrite + Unpin),
    errors: &mut (impl AsyncWrite + Unpin),
) -> Result<i32, String> {
    let (stream, _) = ask(link, &ReachAsk::Exec { command: exec.command, cwd: exec.cwd, terminal: exec.terminal }).await?;
    let (mut from, mut to) = tokio::io::split(stream);
    let sending = async {
        let mut chunk = vec![0; CHUNK];
        let mut input = input;
        loop {
            let read = async {
                match input.as_mut() {
                    Some(input) => input.read(&mut chunk).await.unwrap_or(0),
                    None => 0,
                }
            };
            let frame = tokio::select! {
                Some(size) = sizes.recv() => Frame::Size(size),
                read = read => if read == 0 { Frame::Finished } else { Frame::Data(Bytes::copy_from_slice(&chunk[..read])) },
            };
            if send(&mut to, &frame).await.is_err() || frame == Frame::Finished {
                break;
            }
        }
        std::future::pending::<()>().await;
    };
    let receiving = async {
        loop {
            match receive(&mut from).await {
                Ok(Frame::Data(bytes)) => write(out, &bytes).await?,
                Ok(Frame::Errors(bytes)) => write(errors, &bytes).await?,
                Ok(Frame::Exit(code)) => return Ok(code),
                Ok(Frame::Problem(why)) => return Err(why),
                Ok(Frame::Finished | Frame::Size(_)) => {}
                Err(_) => {
                    let _ = tokio::time::timeout(REASON_WAIT, link.end.wait()).await;
                    return Err(link.end.why().to_owned());
                }
            }
        }
    };
    tokio::select! {
        () = sending => unreachable!("it waits for ever"),
        code = receiving => code,
    }
}

async fn write(to: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<(), String> {
    to.write_all(bytes).await.map_err(text)?;
    to.flush().await.map_err(text)
}

/// Copies a file or folder to the other computer and says where it is now.
pub async fn put(link: &Mux, from: &Path, to: &str) -> Result<String, String> {
    let (name, folder) = files::named(from).map_err(|err| format!("{}: {err}", from.display()))?;
    let (mut stream, _) = ask(link, &ReachAsk::Put { path: to.to_owned(), name, folder }).await?;
    let sent = files::pack(from, &mut stream).await;
    let answer: ReachAnswer = match hear(&mut stream).await {
        Ok(answer) => answer,
        Err(_) => return Err(sent.err().map_or_else(|| link.end.why().to_owned(), text)),
    };
    match (sent, answer.problem) {
        (_, Some(problem)) => Err(problem),
        (Err(err), None) => Err(err.to_string()),
        (Ok(()), None) => Ok(answer.name.unwrap_or_else(|| to.to_owned())),
    }
}

/// Copies a file or folder from the other computer and says where it is now.
pub async fn get(link: &Mux, from: &str, to: &Path) -> Result<PathBuf, String> {
    let (mut stream, answer) = ask(link, &ReachAsk::Get { path: from.to_owned() }).await?;
    let target = files::place(to, answer.name.as_deref().unwrap_or("copy"));
    files::unpack(&mut stream, &target, answer.folder).await.map_err(|err| format!("{}: {err}", target.display()))?;
    Ok(target)
}
