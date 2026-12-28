use std::ffi::OsStr;
use std::io::Write as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Once;
use std::time::Duration;

/// Puts the tests' database folders in another place than the system's temporary folder, such as a bigger disk.
pub const DATABASE_DIR_ENV: &str = "AUTOPILOT_TEST_DATABASE_DIR";

/// Longer than nextest lets any test run (`.config/nextest.toml`).
pub const ABANDONED_AFTER: Duration = Duration::from_secs(60 * 60);

pub fn database_parent() -> PathBuf {
    let parent = std::env::var_os(DATABASE_DIR_ENV).filter(|dir| !dir.is_empty()).map_or_else(std::env::temp_dir, PathBuf::from);
    std::fs::create_dir_all(&parent).unwrap_or_else(|err| panic!("creating {}: {err}", parent.display()));
    std::path::absolute(parent).unwrap()
}

const STOP_WITH_TEST: &str = include_str!("../../../../scripts/stop-with-test.sh");

/// A process of its own that outlives this one: once this one is gone, however it ended, it stops what this one started.
pub struct Watchdog(Child);

impl Watchdog {
    pub fn over_database(folder: &Path) -> Watchdog {
        Watchdog::start(folder.as_os_str())
    }

    pub fn over_server(pid: u32) -> Watchdog {
        let mut watchdog = Watchdog::start(OsStr::new(""));
        writeln!(watchdog.0.stdin.as_mut().unwrap(), "server {pid}").expect("naming the server to its watchdog");
        watchdog
    }

    fn start(folder: &OsStr) -> Watchdog {
        end_with_the_runner();
        let child = Command::new("/bin/sh")
            .args(["-c", STOP_WITH_TEST])
            .env("FOLDER", folder)
            .current_dir("/")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starting a watchdog");
        Watchdog(child)
    }

    /// What happens when the test is gone, up to the end of the cleanup.
    pub fn lose_the_test(mut self) {
        drop(self.0.stdin.take());
        self.0.wait().unwrap();
    }

    pub fn dismiss(mut self) {
        let _ = self.0.stdin.take().unwrap().write_all(b"closed\n");
        let _ = self.0.wait();
    }
}

/// nextest's own end reaches no test, so a stuck one would keep its database for good.
fn end_with_the_runner() {
    static WATCHING: Once = Once::new();
    if std::env::var_os("NEXTEST").is_none() {
        return;
    }
    WATCHING.call_once(|| {
        let runner = std::os::unix::process::parent_id();
        std::thread::spawn(move || {
            while std::os::unix::process::parent_id() == runner {
                std::thread::sleep(Duration::from_millis(500));
            }
            std::process::exit(1);
        });
    });
}

fn is_in_use(postgres: &Path) -> bool {
    match std::fs::read_to_string(postgres.join("postmaster.pid")) {
        Ok(contents) => contents.lines().next().and_then(|line| line.trim().parse().ok()).is_none_or(autopilot_server::lock::is_process_alive),
        Err(err) => err.kind() != std::io::ErrorKind::NotFound,
    }
}

fn is_older_than(path: &Path, age: Duration) -> bool {
    let modified = path.symlink_metadata().and_then(|metadata| metadata.modified());
    modified.is_ok_and(|at| at.elapsed().is_ok_and(|elapsed| elapsed > age))
}

pub fn sweep(parent: &Path, age: Duration) {
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    for entry in entries.filter_map(Result::ok) {
        let (folder, postgres) = (entry.path(), entry.path().join("pg"));
        let is_test_database = entry.file_name().to_string_lossy().starts_with(".tmp")
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && postgres.symlink_metadata().is_ok_and(|metadata| metadata.is_dir());
        if is_test_database && is_older_than(&folder, age) && is_older_than(&postgres, age) && !is_in_use(&postgres) {
            let _ = std::fs::remove_dir_all(&folder);
        }
    }
}

pub fn sweep_once(parent: &Path) {
    static SWEPT: Once = Once::new();
    SWEPT.call_once(|| sweep(parent, ABANDONED_AFTER));
}
