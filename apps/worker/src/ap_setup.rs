//! `ap setup`: `ap` in the user's own shell and Autopilot's MCP server in their harnesses' own configuration. It adds what is missing and changes nothing else.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use autopilot_contracts::harness::{DetectedHarness, HarnessStatus};
use autopilot_worker_kit::autopilot_mcp::{free_name, own, server};
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::env::{raw_var, INSIDE_RUN_ENV};
use autopilot_worker_kit::paths::{home_dir, same_path, split_path_list};
use autopilot_worker_kit::tools::{called_dir, command_file};

const MARK: &str = "Added by `ap setup`";

fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn launcher(command: &Path) -> String {
    if cfg!(windows) {
        return format!("@echo off\r\nrem {MARK}\r\ncall \"{}\" %*\r\nexit /b %ERRORLEVEL%\r\n", command.display());
    }
    format!("#!/bin/sh\n# {MARK}\nexec {} \"$@\"\n", quoted(command))
}

fn write_launcher(command: &Path, bin: &Path) -> Result<PathBuf> {
    let file = command_file(bin);
    match std::fs::read_to_string(&file) {
        Ok(text) if text == launcher(command) => return Ok(file),
        Ok(text) if text.contains(MARK) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        _ => anyhow::bail!("{} is another program, so it was left alone; move it and run `ap setup` again", file.display()),
    }
    std::fs::create_dir_all(bin)?;
    std::fs::write(&file, launcher(command)).with_context(|| format!("could not write {}", file.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(file)
}

/// The file the user's shell reads at its start, and the line that puts `~/.local/bin` on its PATH.
fn profile(shell: &str, home: &Path) -> Option<(PathBuf, &'static str)> {
    const EXPORT: &str = "export PATH=\"$HOME/.local/bin:$PATH\"";
    match Path::new(shell).file_name()?.to_str()? {
        "zsh" => Some((raw_var("ZDOTDIR").map_or_else(|| home.to_path_buf(), PathBuf::from).join(".zshrc"), EXPORT)),
        // A login shell reads only the first of these, and a terminal on a Mac opens a login shell.
        "bash" if cfg!(target_os = "macos") => {
            let files = [".bash_profile", ".bash_login", ".profile"].map(|name| home.join(name));
            Some((files.iter().find(|file| file.exists()).unwrap_or(&files[0]).clone(), EXPORT))
        }
        "bash" => Some((home.join(".bashrc"), EXPORT)),
        "fish" => Some((home.join(".config/fish/conf.d/autopilot.fish"), "fish_add_path \"$HOME/.local/bin\"")),
        _ => None,
    }
}

fn put_on_path(bin: &Path, shell: &str, home: &Path) -> Result<String> {
    let Some((file, line)) = profile(shell, home) else {
        return Ok(format!("Add {} to your PATH to use it.", bin.display()));
    };
    let text = autopilot_worker_kit::autopilot_mcp::read(&file)?;
    if !text.lines().any(|own| own.trim() == line) {
        std::fs::create_dir_all(file.parent().unwrap_or(home))?;
        let gap = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
        std::fs::write(&file, format!("{text}{gap}\n# {MARK}\n{line}\n")).with_context(|| format!("could not write {}", file.display()))?;
    }
    Ok(format!("{} puts {} on your PATH; open a new terminal to use it.", file.display(), bin.display()))
}

fn shell() -> String {
    #[cfg(unix)]
    return autopilot_platform::pty::login_shell();
    #[cfg(not(unix))]
    String::new()
}

/// Puts a command that starts `command` in `~/.local/bin`, and that folder on the user's PATH.
pub fn install_command(command: &Path) -> Result<(PathBuf, String)> {
    let home = home_dir();
    let bin = home.join(".local").join("bin");
    let file = write_launcher(command, &bin)?;
    let path = raw_var("PATH").unwrap_or_default();
    if !split_path_list(&path).any(|dir| same_path(dir, &bin.display().to_string())) {
        let said = put_on_path(&bin, &shell(), &home)?;
        return Ok((file, said));
    }
    let said = match which_all("ap", &[]).into_iter().next().filter(|first| !same_path(&first.display().to_string(), &file.display().to_string())) {
        Some(first) => format!("Another ap comes first on your PATH: {}.", first.display()),
        None => "It is on your PATH.".to_owned(),
    };
    Ok((file, said))
}

async fn register(found: &DetectedHarness, command: &Path) -> Result<Option<String>> {
    let Some(harness) = found.adapter.as_deref().and_then(crate::registry::harness) else { return Ok(None) };
    let servers = harness.own_mcp_servers()?;
    if let Some(own) = own(&servers) {
        return Ok(Some(format!("already has Autopilot's MCP server, as {}", own.name)));
    }
    let server = server(free_name(servers.keys()), command);
    let binary = found.path.clone().unwrap_or_else(|| found.id.clone());
    harness.add_mcp_server(&binary, &server).await?;
    anyhow::ensure!(own(&harness.own_mcp_servers()?).is_some(), "it does not show the server that was added");
    Ok(Some(format!("added Autopilot's MCP server, as {}", server.key)))
}

pub async fn run() -> i32 {
    match set_up().await {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(err) => {
            eprintln!("autopilot: {err:#}");
            1
        }
    }
}

async fn set_up() -> Result<bool> {
    anyhow::ensure!(raw_var(INSIDE_RUN_ENV).is_none(), "a run already has ap and its MCP server; run `ap setup` in your own terminal");
    let dir = called_dir().context("run the ap in the bin folder of this computer's worker, such as ~/.autopilot/runtimes/rt_local/bin/ap setup")?;
    crate::registry::load()?;
    let (command, said) = install_command(&command_file(&dir))?;
    println!("ap: {}. {said}", command.display());
    let mut whole = true;
    for found in crate::detect::detect_harnesses(true).await.iter().filter(|found| found.status != HarnessStatus::Missing) {
        if found.status == HarnessStatus::Broken {
            println!("{}: left alone, because it does not start: {}", found.name, found.detail);
            continue;
        }
        match register(found, &command).await {
            Ok(Some(said)) => println!("{}: {said}", found.name),
            Ok(None) => {}
            Err(err) => {
                whole = false;
                println!("{}: not added: {err:#}", found.name);
            }
        }
    }
    Ok(whole)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn the_command_starts_the_workers_ap_and_replaces_only_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let (worker, bin) = (dir.path().join("it's a data dir").join("ap"), dir.path().join("bin"));
        script(&worker, "#!/bin/sh\necho \"$1 $2\"\n");
        let file = write_launcher(&worker, &bin).unwrap();
        assert_eq!(write_launcher(&worker, &bin).unwrap(), file);
        let said = std::process::Command::new(&file).args(["a b", "c"]).output().unwrap();
        assert_eq!(String::from_utf8(said.stdout).unwrap(), "a b c\n");

        let moved = dir.path().join("other").join("ap");
        write_launcher(&moved, &bin).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains("other/ap"), "a worker that moved is followed");
        std::fs::write(&file, "#!/bin/sh\necho mine\n").unwrap();
        assert!(write_launcher(&worker, &bin).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "#!/bin/sh\necho mine\n");
    }

    #[test]
    fn a_shells_profile_gets_the_folder_once_and_keeps_what_it_had() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".local/bin");
        let (file, line) = profile("/bin/bash", home.path()).unwrap();
        std::fs::write(&file, "alias x=y").unwrap();
        for _ in 0..2 {
            put_on_path(&bin, "/bin/bash", home.path()).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("alias x=y\n\n# {MARK}\n{line}\n"));
        assert!(put_on_path(&bin, "/opt/homebrew/bin/fish", home.path()).unwrap().contains("autopilot.fish"));
        assert!(put_on_path(&bin, "/bin/tcsh", home.path()).unwrap().starts_with("Add "));
    }
}
