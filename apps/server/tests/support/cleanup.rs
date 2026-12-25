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

const STOP_DATABASE: &str = r#"
trap '' HUP INT TERM
read -r _ && exit 0
socket=$(sed -n 5p "$FOLDER/pg/postmaster.pid" 2>/dev/null)
name=${FOLDER##*/}
signal=QUIT
quiet=0
round=0
while [ "$quiet" -lt 10 ] && [ "$round" -lt 200 ]; do
  round=$((round + 1))
  [ "$round" -eq 100 ] && signal=KILL
  if pkill -"$signal" -f -- "-D .*/$name/pg( |\$)"; then
    quiet=0
  else
    quiet=$((quiet + 1))
    rm -rf "$FOLDER"
  fi
  sleep 0.1
done
case $socket in */pgl-*) rm -rf "$socket" "$socket.log" ;; esac
"#;

const STOP_SERVER: &str = r#"
trap '' HUP INT TERM
read -r _ && exit 0
kill -TERM "$SERVER"
round=0
while kill -0 "$SERVER" && [ "$round" -lt 50 ]; do
  round=$((round + 1))
  sleep 0.1
done
kill -KILL "$SERVER"
"#;

/// A process of its own that outlives this one: once this one is gone, however it ended, it stops what this one started.
pub struct Watchdog(Child);

impl Watchdog {
    pub fn over_database(folder: &Path) -> Watchdog {
        Watchdog::start(STOP_DATABASE, "FOLDER", folder.as_os_str())
    }

    pub fn over_server(pid: u32) -> Watchdog {
        Watchdog::start(STOP_SERVER, "SERVER", pid.to_string().as_ref())
    }

    fn start(script: &str, name: &str, value: &OsStr) -> Watchdog {
        end_with_the_runner();
        let child = Command::new("/bin/sh")
            .args(["-c", script])
            .env(name, value)
            .current_dir("/")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starting a watchdog");
        Watchdog(child)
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
