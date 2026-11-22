//! Every line the worker logs, also appended to a file so a stall can be
//! diagnosed after the terminal that started the worker is gone.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use autopilot_contracts::js::now_iso;

/// The file is moved to `<name>.1` (replacing the previous one) at this size.
const MAX_BYTES: u64 = 10 * 1024 * 1024;

struct LogFile {
    path: PathBuf,
    file: File,
    bytes: u64,
}

static LOG: OnceLock<Mutex<LogFile>> = OnceLock::new();

fn open_append(path: &Path) -> std::io::Result<(File, u64)> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let bytes = file.metadata()?.len();
    Ok((file, bytes))
}

/// Start writing to `path`. Lines logged before this go to stdout only.
pub fn open(path: PathBuf) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let (file, bytes) = open_append(&path)?;
    let _ = LOG.set(Mutex::new(LogFile { path, file, bytes }));
    Ok(())
}

fn rotated(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

impl LogFile {
    fn write(&mut self, line: &str) {
        if self.bytes + line.len() as u64 > MAX_BYTES {
            let _ = std::fs::rename(&self.path, rotated(&self.path));
            match open_append(&self.path) {
                Ok((file, bytes)) => (self.file, self.bytes) = (file, bytes),
                Err(_) => return,
            }
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.bytes += line.len() as u64;
        }
    }
}

/// Print one line and append it, timestamped, to the log file.
pub fn line(message: &str) {
    println!("[runtime] {message}");
    if let Some(log) = LOG.get() {
        log.lock().unwrap_or_else(|p| p.into_inner()).write(&format!("{} {message}\n", now_iso()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_moves_aside_and_starts_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("worker.log");
        let (file, _) = open_append(&path).unwrap();
        let mut log = LogFile { path: path.clone(), file, bytes: 0 };
        log.write("first line\n");
        log.write("second\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first line\nsecond\n");
        assert!(!rotated(&path).exists());

        log.bytes = MAX_BYTES;
        log.write("after\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after\n");
        assert_eq!(std::fs::read_to_string(rotated(&path)).unwrap(), "first line\nsecond\n");
    }
}
