//! Finding executables, and the ones detection proved work.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use autopilot_contracts::harness::{DetectedHarness, HarnessStatus};

use crate::paths::home_dir;

/// Whether `file` is an executable file.
pub fn is_executable(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(file).map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        file.is_file()
    }
}

/// The file names a command resolves to. Windows runs a bare name through
/// `PATHEXT` (`claude.exe`, `npm.cmd`); a file with no extension there is
/// npm's shell shim for Git Bash, which Windows itself cannot start, so it is
/// never a candidate. Elsewhere the name is the file.
pub fn executable_names(binary: &str, windows: bool, pathext: Option<&str>) -> Vec<String> {
    if !windows {
        return vec![binary.to_owned()];
    }
    let pathext = pathext.filter(|value| !value.trim().is_empty()).unwrap_or(".COM;.EXE;.BAT;.CMD");
    let extensions: Vec<String> = pathext.split(';').map(|ext| ext.trim().to_ascii_lowercase()).filter(|ext| ext.starts_with('.')).collect();
    let lower = binary.to_ascii_lowercase();
    if extensions.iter().any(|ext| lower.ends_with(ext.as_str())) {
        return vec![binary.to_owned()];
    }
    extensions.iter().map(|ext| format!("{binary}{ext}")).collect()
}

fn names_here(binary: &str) -> Vec<String> {
    executable_names(binary, cfg!(windows), std::env::var("PATHEXT").ok().as_deref())
}

/// Every installation of a binary, in PATH precedence order, then the usual
/// install locations a GUI-launched process's shorter PATH misses.
///
/// One name on PATH is not one install: a stale npm shim can shadow a working
/// Homebrew cask. Symlink chains that collapse to one file are listed once.
pub fn which_all(binary: &str, extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    if binary.contains(std::path::MAIN_SEPARATOR) || binary.contains('/') {
        let path = PathBuf::from(binary);
        let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let file = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        return names_here(&file).into_iter().map(|name| parent.join(name)).filter(|path| is_executable(path)).take(1).collect();
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    if let Some(own) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
        dirs.push(own);
    }
    dirs.extend([PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin"), home_dir().join(".local/bin")]);
    if cfg!(windows) {
        // npm's global folder, missing from PATH when the worker was started before npm was installed.
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
    }
    dirs.extend(extra_dirs.iter().cloned());

    let names = names_here(binary);
    let mut found = Vec::new();
    let mut seen = Vec::new();
    for dir in dirs.into_iter().filter(|dir| !dir.as_os_str().is_empty()) {
        for name in &names {
            let candidate = dir.join(name);
            if !is_executable(&candidate) {
                continue;
            }
            let real = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
            if seen.contains(&real) {
                continue;
            }
            seen.push(real);
            found.push(candidate);
        }
    }
    found
}

fn verified() -> &'static RwLock<HashMap<String, String>> {
    static VERIFIED: std::sync::LazyLock<RwLock<HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);
    &VERIFIED
}

/// Remember the executables detection proved work, per harness.
///
/// Adapters must not resolve a binary through PATH again: PATH can hold a
/// broken install that shadows the working one, and detection already picked
/// the one that answers `--version`.
pub fn record_verified_binaries(harnesses: &[DetectedHarness]) {
    let mut map = verified().write().unwrap_or_else(|poisoned| poisoned.into_inner());
    map.clear();
    for harness in harnesses {
        if let (HarnessStatus::Ready, Some(path)) = (harness.status, harness.path.as_ref()) {
            map.insert(harness.id.clone(), path.clone());
        }
    }
}

/// The binary to run for a harness: `AUTOPILOT_<ID>_BIN`, else the verified
/// one, else `fallback`.
pub fn harness_binary(harness_id: &str, fallback: &str) -> String {
    let variable = format!("AUTOPILOT_{}_BIN", harness_id.to_uppercase().replace('-', "_"));
    if let Some(value) = crate::env::raw_var(&variable) {
        return value;
    }
    verified().read().unwrap_or_else(|poisoned| poisoned.into_inner()).get(harness_id).cloned().unwrap_or_else(|| fallback.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_resolves_a_bare_name_through_pathext_and_skips_the_shell_shim() {
        assert_eq!(executable_names("claude", false, Some(".EXE")), ["claude"]);
        assert_eq!(executable_names("claude", true, None), ["claude.com", "claude.exe", "claude.bat", "claude.cmd"]);
        assert_eq!(executable_names("npm", true, Some(".EXE;.CMD;;junk")), ["npm.exe", "npm.cmd"]);
        assert_eq!(executable_names("npm.CMD", true, Some(".EXE;.CMD")), ["npm.CMD"]);
    }

    #[test]
    fn an_explicit_path_is_checked_as_given() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(if cfg!(windows) { "tool.exe" } else { "tool" });
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let asked = dir.path().join("tool").display().to_string();
        assert_eq!(which_all(&asked, &[]), [file]);
        assert!(which_all(&dir.path().join("absent").display().to_string(), &[]).is_empty());
    }
}
