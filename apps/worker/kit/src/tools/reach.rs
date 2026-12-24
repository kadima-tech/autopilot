//! `ap device exec`, `shell`, `cp` and `forward`: another computer from here, without moving the run.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use autopilot_contracts::reach::{ReachAsk, ReachCommand, TerminalSize};
use autopilot_reach::near::{ask, exec, get, put, Exec};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::ap::Platform;
use super::{take_value, ToolOutcome};
use crate::reach::Reach;

pub(super) const VERBS: [&str; 4] = ["exec", "shell", "cp", "forward"];

/// The exit code when the other computer could not be reached, as `ssh` has it.
const NOT_REACHED: i32 = 255;
const TRY_AGAIN: Duration = Duration::from_secs(3);
const TRIES: usize = 10;

fn not_reached(problem: impl std::fmt::Display) -> ToolOutcome {
    ToolOutcome { code: NOT_REACHED, ..ToolOutcome::fail(problem.to_string()) }
}

#[derive(Debug, PartialEq)]
struct Parsed {
    cwd: Option<String>,
    device: String,
    command: Vec<String>,
}

/// Options come before the device or the command; everything after the device is the command, as with `ssh`.
fn parse(args: &[String]) -> Result<Parsed, ToolOutcome> {
    let mut parsed = Parsed { cwd: None, device: String::new(), command: Vec::new() };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cwd" => {
                parsed.cwd = Some(take_value(args, i, "--cwd")?);
                i += 1;
            }
            "--" => {
                parsed.command = args[i + 1..].to_vec();
                break;
            }
            option if option.starts_with("--") => return Err(ToolOutcome::usage(&format!("unknown option {option}; put the command after --"))),
            device if parsed.device.is_empty() => parsed.device = device.to_owned(),
            _ => {
                parsed.command = args[i..].to_vec();
                break;
            }
        }
        i += 1;
    }
    if parsed.device.is_empty() {
        return Err(ToolOutcome::usage("say which computer, by its name or id; ap device list shows them"));
    }
    Ok(parsed)
}

fn command(mut words: Vec<String>) -> Option<ReachCommand> {
    match words.len() {
        0 => None,
        1 => words.pop().map(ReachCommand::Line),
        _ => Some(ReachCommand::Program(words)),
    }
}

/// `gpu-box:/tmp/x`, and not a local path or a Windows drive.
fn remote(place: &str) -> Option<(&str, &str)> {
    let (device, path) = place.split_once(':')?;
    let local = device.len() < 2 || device.contains(['/', '\\']) || device.starts_with('.');
    (!local).then_some((device, path))
}

fn number(text: &str) -> Option<u16> {
    text.parse().ok().filter(|port| *port > 0)
}

#[cfg(unix)]
mod terminal {
    use super::TerminalSize;
    use tokio::sync::mpsc;

    fn is_terminal() -> bool {
        use std::io::IsTerminal as _;
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    }

    pub fn size() -> Option<TerminalSize> {
        // SAFETY: an all-zero winsize is valid, and TIOCGWINSZ writes one.
        let size = unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            (libc::ioctl(1, libc::TIOCGWINSZ as _, &mut size) == 0).then_some(size)
        };
        is_terminal().then(|| size.filter(|size| size.ws_col > 0).map_or(TerminalSize { cols: 80, rows: 24 }, |size| TerminalSize { cols: size.ws_col, rows: size.ws_row }))
    }

    /// Hands every key to the other computer until it is dropped.
    pub struct Raw(libc::termios);

    impl Raw {
        pub fn enter() -> Option<Raw> {
            // SAFETY: tcgetattr fills the all-zero termios before it is used; the settings go back to the same terminal.
            unsafe {
                let mut before: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(0, &mut before) != 0 {
                    return None;
                }
                let mut raw = before;
                libc::cfmakeraw(&mut raw);
                libc::tcsetattr(0, libc::TCSADRAIN, &raw);
                Some(Raw(before))
            }
        }
    }

    impl Drop for Raw {
        fn drop(&mut self) {
            // SAFETY: the settings tcgetattr gave for this terminal.
            unsafe {
                libc::tcsetattr(0, libc::TCSADRAIN, &self.0);
            }
        }
    }

    pub fn follow(sizes: mpsc::Sender<TerminalSize>) {
        let Ok(mut changed) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change()) else { return };
        tokio::spawn(async move {
            while changed.recv().await.is_some() {
                let Some(size) = size() else { return };
                if sizes.send(size).await.is_err() {
                    return;
                }
            }
        });
    }
}

#[cfg(not(unix))]
mod terminal {
    use super::TerminalSize;

    pub fn size() -> Option<TerminalSize> {
        None
    }

    pub enum Raw {}

    impl Raw {
        pub fn enter() -> Option<Raw> {
            None
        }
    }

    pub fn follow(_: tokio::sync::mpsc::Sender<TerminalSize>) {}
}

async fn execute(platform: Platform, parsed: Parsed, shell: bool) -> ToolOutcome {
    let command = match command(parsed.command) {
        Some(command) if !shell => command,
        None if shell => ReachCommand::Shell,
        Some(_) => return ToolOutcome::usage("device shell takes no command; use device exec"),
        None => return ToolOutcome::usage("device exec needs the command, such as: ap device exec gpu-box -- nvidia-smi"),
    };
    let size = shell.then(terminal::size).flatten();
    let link = match Reach::new(platform, &parsed.device).link().await {
        Ok(link) => link,
        Err(problem) => return not_reached(problem),
    };
    let (sizes, changes) = mpsc::channel(1);
    let ended = {
        let raw = size.and_then(|_| terminal::Raw::enter());
        if raw.is_some() {
            terminal::follow(sizes);
        }
        exec(&link, Exec { command, cwd: parsed.cwd, terminal: size }, Some(tokio::io::stdin()), changes, &mut tokio::io::stdout(), &mut tokio::io::stderr()).await
    };
    match ended {
        Ok(code) => ToolOutcome { code, ..ToolOutcome::default() },
        Err(problem) => not_reached(format!("{}: {problem}", parsed.device)),
    }
}

async fn copy(platform: Platform, args: &[String]) -> ToolOutcome {
    let [from, to] = args else { return ToolOutcome::usage("device cp needs two places, one of them on another computer: ap device cp ./model.bin gpu-box:/tmp/") };
    let (device, sending) = match (remote(from), remote(to)) {
        (None, Some((device, _))) => (device, true),
        (Some((device, _)), None) => (device, false),
        (Some(_), Some(_)) => return ToolOutcome::usage("device cp copies between here and one other computer; copy it here first"),
        (None, None) => return ToolOutcome::usage("neither place names a computer; write the other one as gpu-box:/tmp/"),
    };
    let link = match Reach::new(platform, device).link().await {
        Ok(link) => link,
        Err(problem) => return not_reached(problem),
    };
    let there = |place: &str| remote(place).map(|(_, path)| path.to_owned()).unwrap_or_default();
    let copied = if sending { put(&link, Path::new(from), &there(to)).await.map(|path| format!("{device}:{path}")) } else { get(&link, &there(from), Path::new(to)).await.map(|path| path.display().to_string()) };
    match copied {
        Ok(place) => ToolOutcome::print(vec![format!("Copied to {place}.")]),
        Err(problem) => ToolOutcome::fail(problem),
    }
}

/// Serves a port here until the other computer is out of reach.
async fn forward(platform: Platform, place: &str, port: Option<u16>) -> ToolOutcome {
    let (device, wanted) = match place.rsplit_once(':') {
        Some((device, port)) => match number(port) {
            Some(port) => (device, Some(port)),
            None => return ToolOutcome::usage("the port is a number, such as gpu-box:8080"),
        },
        None => (place, None),
    };
    let reach = Arc::new(if wanted.is_some() { Reach::new(platform, device) } else { Reach::to_phones(platform, device) });
    let mut link = match reach.link().await {
        Ok(link) => link,
        Err(problem) => return not_reached(problem),
    };
    let there = wanted.map_or(ReachAsk::Adb, |port| ReachAsk::Port { port });
    if let Err(problem) = ask(&link, &there).await {
        eprintln!("ap: {problem}");
    }
    let listener = match (TcpListener::bind(("127.0.0.1", port.or(wanted).unwrap_or(0))).await, port) {
        (Ok(listener), _) => listener,
        (Err(err), Some(port)) => return ToolOutcome::fail(format!("could not listen on port {port}: {err}")),
        (Err(_), None) => match TcpListener::bind(("127.0.0.1", 0)).await {
            Ok(listener) => listener,
            Err(err) => return ToolOutcome::fail(format!("could not listen here: {err}")),
        },
    };
    let here = listener.local_addr().map(|address| address.port()).unwrap_or_default();
    match wanted {
        Some(port) => println!("127.0.0.1:{here} is port {port} on {device}, for as long as this command runs."),
        None => println!("ADB_SERVER_SOCKET=tcp:127.0.0.1:{here}\nWith that variable, adb reaches the phone, for as long as this command runs."),
    }
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((mut client, _)) = accepted else { continue };
                let (reach, there) = (reach.clone(), there.clone());
                tokio::spawn(async move {
                    let opened = async { ask(&reach.link().await?, &there).await };
                    match opened.await {
                        Ok((mut stream, _)) => drop(tokio::io::copy_bidirectional(&mut client, &mut stream).await),
                        Err(problem) => eprintln!("ap: {problem}"),
                    }
                });
            }
            () = link.end.wait() => {
                let mut tries = 0;
                link = loop {
                    match reach.link().await {
                        Ok(link) => break link,
                        Err(problem) if tries == TRIES => return not_reached(format!("{device}: {problem}")),
                        Err(_) => tries += 1,
                    }
                    tokio::time::sleep(TRY_AGAIN).await;
                };
            }
        }
    }
}

pub(super) async fn run(platform: Platform, verb: &str, args: &[String]) -> ToolOutcome {
    match verb {
        "cp" => copy(platform, args).await,
        "forward" => {
            let (place, port) = match args {
                [place] => (place, None),
                [place, flag, port] | [flag, port, place] if flag == "--port" => match number(port) {
                    Some(port) => (place, Some(port)),
                    None => return ToolOutcome::usage("--port takes a number"),
                },
                _ => return ToolOutcome::usage("device forward needs a computer and a port, such as: ap device forward gpu-box:8080"),
            };
            forward(platform, place, port).await
        }
        _ => match parse(args) {
            Ok(parsed) => execute(platform, parsed, verb == "shell").await,
            Err(outcome) => outcome,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn everything_after_the_computer_is_the_command() {
        let parsed = parse(&words("--cwd /srv gpu-box -- nvidia-smi --list")).unwrap();
        assert_eq!((parsed.cwd.as_deref(), parsed.device.as_str(), parsed.command), (Some("/srv"), "gpu-box", words("nvidia-smi --list")));
        assert_eq!(parse(&words("gpu-box ls --all")).unwrap().command, words("ls --all"));
        assert!(parse(&words("--loud gpu-box")).is_err() && parse(&[]).is_err());
    }

    #[test]
    fn one_word_is_a_line_for_the_shell_and_more_are_a_program() {
        assert_eq!(command(vec!["ls | wc".into()]), Some(ReachCommand::Line("ls | wc".into())));
        assert_eq!(command(words("ls -l")), Some(ReachCommand::Program(words("ls -l"))));
        assert_eq!(command(Vec::new()), None);
    }

    #[test]
    fn a_place_on_another_computer_is_told_from_a_path_here() {
        assert_eq!(remote("gpu-box:/tmp/"), Some(("gpu-box", "/tmp/")));
        assert_eq!(remote("Mac Studio:~/x"), Some(("Mac Studio", "~/x")));
        for here in ["./a:b", "/tmp/a:b", "C:\\x", "plain"] {
            assert_eq!(remote(here), None, "{here}");
        }
    }
}
