mod support;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use autopilot_server::lock::is_process_alive;
use support::cleanup::{sweep, Watchdog, DATABASE_DIR_ENV};
use support::{start, Database, DATABASE_URL_ENV};

const START_LIMIT: Duration = Duration::from_secs(600);

const HOLD_ENV: &str = "AUTOPILOT_TEST_HOLD_DATABASE";

/// Does nothing by itself; the tests below run it in a process of its own, to kill.
#[tokio::test]
async fn holds_a_database() {
    let Some(ready) = std::env::var_os(HOLD_ENV).map(PathBuf::from) else { return };
    let database = Database::open().await.unwrap();
    let folder = database.data_dir().parent().unwrap().to_path_buf();
    let server = start(&database.data_dir(), &database.url).await;
    let postmaster = std::fs::read_to_string(folder.join("pg/postmaster.pid")).unwrap();
    let draft = ready.with_extension("draft");
    std::fs::write(&draft, format!("{}\n{}\n{}", postmaster.lines().next().unwrap(), server.pid(), folder.display())).unwrap();
    std::fs::rename(draft, ready).unwrap();
    std::future::pending::<()>().await;
}

/// A test run whose sandbox denies the embedded engine names another database, and has nothing to clean up.
fn uses_embedded_engine() -> bool {
    std::env::var(DATABASE_URL_ENV).map_or(true, |url| url.is_empty())
}

fn hold(command: &mut Command, parent: &Path, ready: &Path) -> Child {
    command
        .args(["--exact", "holds_a_database"])
        .env(HOLD_ENV, ready)
        .env(DATABASE_DIR_ENV, parent)
        .env("NEXTEST", "1")
        .stdin(Stdio::null())
        .stdout(File::create(said(ready)).unwrap())
        .spawn()
        .unwrap()
}

fn said(ready: &Path) -> PathBuf {
    ready.with_extension("said")
}

/// Waits for what a held test does, and fails with its own words when it ends before that.
fn while_held(test: &mut Child, ready: &Path, mut holds: impl FnMut() -> bool) {
    eventually("the database never started", START_LIMIT, || {
        let ended = test.try_wait().unwrap();
        let holds = holds();
        assert!(holds || ended.is_none(), "the test that holds the database ended with {ended:?}: {}", std::fs::read_to_string(said(ready)).unwrap());
        holds
    });
}

fn eventually(what: &str, limit: Duration, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !holds() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Held {
    postgres: i32,
    server: i32,
    folder: PathBuf,
}

fn held(test: &mut Child, ready: &Path) -> Held {
    while_held(test, ready, || ready.exists());
    let text = std::fs::read_to_string(ready).unwrap();
    let [postgres, server, folder] = text.lines().collect::<Vec<_>>().try_into().unwrap();
    Held { postgres: postgres.parse().unwrap(), server: server.parse().unwrap(), folder: folder.into() }
}

fn kill(child: &mut Child) {
    child.kill().unwrap();
    child.wait().unwrap();
}

fn expect_gone(Held { postgres, server, folder }: Held) {
    let limit = Duration::from_secs(10);
    for (name, pid) in [("Postgres", postgres), ("autopilot-server", server)] {
        eventually(&format!("{name} {pid} outlived its test"), limit, || !is_process_alive(pid));
    }
    eventually(&format!("{} was left behind", folder.display()), limit, || !folder.exists());
}

fn postgres_folders(parent: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(parent).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.join("pg").exists()).collect()
}

#[test]
fn a_killed_test_takes_its_database_with_it() {
    if !uses_embedded_engine() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let mut test = hold(&mut Command::new(std::env::current_exe().unwrap()), dir.path(), &ready);
    let held = held(&mut test, &ready);
    assert!(is_process_alive(held.postgres) && is_process_alive(held.server));
    kill(&mut test);
    expect_gone(held);
}

#[test]
fn a_test_killed_while_its_database_starts_leaves_nothing() {
    if !uses_embedded_engine() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let mut test = hold(&mut Command::new(std::env::current_exe().unwrap()), dir.path(), &ready);
    while_held(&mut test, &ready, || !postgres_folders(dir.path()).is_empty());
    let folder = postgres_folders(dir.path()).remove(0);
    kill(&mut test);
    let name = folder.file_name().unwrap().to_str().unwrap();
    let running = || Command::new("pgrep").args(["-f", "--", &format!("-D .*/{name}/pg")]).output().unwrap().status.success();
    eventually(&format!("{} was left behind", folder.display()), Duration::from_secs(10), || !folder.exists() && !running());
}

#[test]
fn a_killed_nextest_ends_its_tests_and_their_databases() {
    if !uses_embedded_engine() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let mut runner = Command::new("/bin/sh");
    runner.args(["-c", "\"$0\" \"$@\"; exit"]).arg(std::env::current_exe().unwrap());
    let mut runner = hold(&mut runner, dir.path(), &ready);
    let held = held(&mut runner, &ready);
    kill(&mut runner);
    expect_gone(held);
}

/// Stands in for a Postgres: it has the same `-D` and waits for its input to end.
fn postgres_in(folder: &Path) -> Child {
    std::fs::create_dir_all(folder.join("pg")).unwrap();
    Command::new("/bin/sh").args(["-c", "read -r line; exit", "postgres", "-D"]).arg(folder.join("pg")).stdin(Stdio::piped()).spawn().unwrap()
}

#[test]
fn a_test_that_is_gone_takes_only_its_own_database_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let [own, same_name, longer_name] = ["one/.tmpAbCdEf", "two/.tmpAbCdEf", "one/.tmpAbCdEf2"].map(|name| dir.path().join(name));
    let mut stopped = postgres_in(&own);
    let mut spared = [&same_name, &longer_name].map(|folder| postgres_in(folder));

    Watchdog::over_database(&own).lose_the_test();

    assert!(stopped.try_wait().unwrap().is_some_and(|status| !status.success()) && !own.exists());
    for (postgres, folder) in spared.iter_mut().zip([&same_name, &longer_name]) {
        assert_eq!(postgres.try_wait().unwrap(), None, "{} belongs to another test", folder.display());
        assert!(folder.join("pg").exists());
        kill(postgres);
    }
}

fn read_lately(folder: &Path) -> (usize, usize) {
    let mut counted = (0, 0);
    for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
        let metadata = entry.metadata().unwrap();
        if metadata.is_dir() {
            let (lately, all) = read_lately(&entry.path());
            counted = (counted.0 + lately, counted.1 + all);
        } else {
            let lately = metadata.accessed().unwrap().elapsed().is_ok_and(|age| age < Duration::from_secs(24 * 60 * 60));
            counted = (counted.0 + usize::from(lately), counted.1 + 1);
        }
    }
    counted
}

/// macOS deletes the temporary files nothing has read for three days, every night, whether or not a test uses them.
#[test]
fn the_files_postgres_runs_from_are_not_old_enough_to_be_cleaned_up() {
    if !uses_embedded_engine() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (ready, runtime) = (dir.path().join("ready"), dir.path().join("runtime"));
    let mut test = hold(Command::new(std::env::current_exe().unwrap()).env("PGLITE_RUNTIME_DIR", &runtime), dir.path(), &ready);
    let held = held(&mut test, &ready);
    let (lately, all) = read_lately(&runtime);
    kill(&mut test);
    expect_gone(held);
    assert!(all > 100, "{all} files are not a whole runtime");
    assert_eq!(lately, all);
}

#[test]
fn only_old_folders_without_a_running_server_are_swept() {
    let dir = tempfile::tempdir().unwrap();
    let hour = Duration::from_secs(60 * 60);
    let make = |name: &str, inner: &str, pid: Option<i32>, age: Duration| {
        let folder = dir.path().join(name);
        let postgres = folder.join(inner);
        std::fs::create_dir_all(&postgres).unwrap();
        if let Some(pid) = pid {
            std::fs::write(postgres.join("postmaster.pid"), format!("{pid}\n")).unwrap();
        }
        for path in [&postgres, &folder] {
            File::open(path).unwrap().set_modified(SystemTime::now() - age).unwrap();
        }
        folder
    };
    let mut ended = Command::new("true").spawn().unwrap();
    let gone = ended.id() as i32;
    ended.wait().unwrap();

    let swept = [make(".tmpgone", "pg", Some(gone), hour * 2), make(".tmpstopped", "pg", None, hour * 2)];
    let kept = [
        make(".tmplive", "pg", Some(std::process::id() as i32), hour * 2),
        make(".tmprecent", "pg", Some(gone), hour / 2),
        make(".tmpother", "data", None, hour * 2),
        make("named", "pg", Some(gone), hour * 2),
    ];
    sweep(dir.path(), hour);
    assert!(swept.iter().all(|folder| !folder.exists()), "{swept:?}");
    assert!(kept.iter().all(|folder| folder.exists()), "{kept:?}");
}
