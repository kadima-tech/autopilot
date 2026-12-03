//! Importing from Conductor answers as the TypeScript API did
//! (`conductor`, see `docs/server.md`): the status read with and without a
//! catalog, `project.importConductor` with its refusals and skips,
//! `project.syncConductor`, and the sync the control plane runs when it
//! starts, with the projects, repositories, workstreams, events and
//! attachments each leaves.
//!
//! Conductor's catalog is a SQLite file built here with the columns the
//! reader looks for (`CONDUCTOR_DB_PATH`); its workspaces are git checkouts
//! in a temporary directory, so the change summaries are real.

mod support;

use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{json, Value};

use support::git::{commit, git, write};
use support::parity::{command, rows_json, Check};
use support::{start_with, Database, Server};

const GROUP: &str = "conductor";

const SCHEMA: &str = "
create table repos (
  id text primary key, name text, remote_url text, root_path text, default_branch text,
  display_order integer, hidden integer default 0, created_at text
);
create table workspaces (
  local_id text primary key, repository_id text, directory_name text, branch text, base_branch text,
  workspace_path text, state text, derived_status text, manual_status text, active_session_id text,
  DEPRECATED_archived integer default 0, updated_at text, created_at text
);
create table sessions (
  id text primary key, workspace_id text, agent_type text, model text, claude_session_id text,
  last_message_at text, updated_at text, created_at text
);
create table session_messages (
  id text primary key, session_id text, role text, content text, created_at text, sent_at text, cancelled_at text
);
create table attachments (
  id text primary key, type text, original_name text, path text, is_draft integer default 0,
  session_message_id text, created_at text
);
";

/// A PNG signature and a few bytes: what the reader recognises an image by.
const PNG: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0];

fn assistant(text: &str) -> String {
    json!({ "type": "assistant", "message": { "role": "assistant", "content": [{ "type": "text", "text": text }, { "type": "tool_use", "name": "Read" }] } }).to_string()
}

/// A checkout on `branch` off `main`: one committed change, one uncommitted, one untracked file.
fn checkout(dir: &Path, name: &str, changed: bool) -> PathBuf {
    let repo = dir.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "README.md", "one\ntwo\n", "start");
    git(&repo, &["checkout", "-q", "-b", name]);
    if changed {
        commit(&repo, "app.txt", "a\nb\nc\n", "work");
        write(&repo.join("README.md"), "one\n");
        write(&repo.join("notes.txt"), "untracked\n");
    }
    repo
}

struct Fixture {
    db: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn open(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.db).unwrap()
    }

    fn create(&self) {
        let conn = self.open();
        conn.execute_batch(SCHEMA).unwrap();
        let root = self.root.display().to_string();
        let path = |name: &str| self.root.join(name).display().to_string();
        let image = self.root.join("screen.png");
        std::fs::write(&image, PNG).unwrap();
        conn.execute_batch(&format!(
            "insert into repos (id, name, remote_url, root_path, default_branch, display_order, hidden) values
               ('r_app', 'Back Office', 'https://github.com/kadima-tech/back-office.git', '{root}/main-checkout', 'main', 0, 0),
               ('r_notes', 'notes', null, '{root}/missing', 'development', 1, 1),
               ('r_side', 'side', 'git@gitlab.com:acme/side.git', null, null, 2, 0),
               ('r_dup', 'existing', 'git@github.com:acme/Existing.git', null, 'main', 3, 0),
               ('r_same', 'Back Office', 'https://github.com/other-org/back-office', null, 'main', 4, 0);
             insert into workspaces (local_id, repository_id, directory_name, branch, base_branch, workspace_path, state, derived_status, manual_status, active_session_id, DEPRECATED_archived, updated_at) values
               ('w_progress', 'r_app', 'warsaw', 'dev/warsaw', 'main', '{progress}', 'ready', 'in-progress', null, 's_b', 0, '2026-11-08T01:00:00.000Z'),
               ('w_empty', 'r_app', 'lima', 'dev/lima', 'main', '{empty}', 'ready', 'in-progress', null, null, 0, '2026-11-07T01:00:00.000Z'),
               ('w_review', 'r_app', 'oslo', null, null, '{root}/gone', 'ready', 'in-progress', 'in-review', null, 0, '2026-11-06T01:00:00.000Z'),
               ('w_archived', 'r_app', 'rome', 'dev/rome', 'main', null, 'archived', 'done', null, null, 0, '2026-11-05T01:00:00.000Z'),
               ('w_flag', 'r_app', 'paris', 'dev/paris', 'main', null, 'ready', 'done', null, null, 1, '2026-11-04T01:00:00.000Z'),
               ('w_side', 'r_side', null, 'side-branch', null, null, 'ready', 'canceled', null, null, 0, null),
               ('w_hidden', 'r_notes', 'notes', 'notes-1', null, null, 'ready', 'in-progress', null, null, 0, '2026-11-03T01:00:00.000Z');
             insert into sessions (id, workspace_id, agent_type, model, claude_session_id, last_message_at) values
               ('s_a', 'w_progress', 'claude', 'sonnet', 'claude-1', '2026-11-08T00:00:00.000Z'),
               ('s_b', 'w_progress', 'acp', 'opencode:openrouter/z-ai/glm-5.2', 'ses_123', '2026-11-07T00:00:00.000Z'),
               ('s_c', 'w_review', 'cursor', 'gpt-5', null, '2026-11-06T00:00:00.000Z'),
               ('s_d', 'w_empty', 'codex', '  ', null, null);
             insert into session_messages (id, session_id, role, content, created_at, sent_at) values
               ('m1', 's_a', 'user', 'Look at this @⟦screen.png⟧(attachment:a1) and @⟦gone.png⟧(attachment:a2) please', '2026-11-08T00:00:01.000Z', '2026-11-08T00:00:01.000Z'),
               ('m2', 's_a', 'assistant', '{assistant_one}', '2026-11-08T00:00:02.000Z', '2026-11-08T00:00:02.000Z'),
               ('m3', 's_a', 'assistant', '{tool}', '2026-11-08T00:00:03.000Z', '2026-11-08T00:00:03.000Z'),
               ('m4', 's_a', 'user', 'never sent', '2026-11-08T00:00:04.000Z', null),
               ('m5', 's_b', 'assistant', 'plain text from an older build', '2026-11-07T00:00:05.000Z', '2026-11-07T00:00:05.000Z'),
               ('m6', 's_b', 'assistant', '{error}', '2026-11-08T00:00:06.000Z', '2026-11-08T00:00:06.000Z'),
               ('m7', 's_a', 'user', '@⟦screen.png⟧(attachment:a1)', '2026-11-08T00:00:07.000Z', '2026-11-08T00:00:07.000Z'),
               ('m8', 's_c', 'user', 'Review it', '2026-11-06T00:00:01.000Z', '2026-11-06T00:00:01.000Z'),
               ('m9', 's_c', 'system', 'ignored', '2026-11-06T00:00:02.000Z', '2026-11-06T00:00:02.000Z');
             insert into attachments (id, type, original_name, path, is_draft, session_message_id) values
               ('a1', 'image', 'screen.png', '{image}', 0, 'm1'),
               ('a2', 'image', 'gone.png', '{root}/gone.png', 0, 'm1'),
               ('a3', 'image', 'draft.png', '{image}', 1, 'm1'),
               ('a4', 'image', 'screen.png', '{image}', 0, 'm7');",
            progress = path("warsaw"),
            empty = path("lima"),
            image = image.display(),
            assistant_one = assistant("Here is the plan.").replace('\'', "''"),
            tool = json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "name": "Bash" }] } }),
            error = json!({ "type": "error", "content": " The model is overloaded. " }),
        ))
        .unwrap();
    }
}

/// What differs between runs but is not under test: temporary paths, the home directory and ids inside text.
struct Masks {
    replacements: Vec<(String, &'static str)>,
    ids: Regex,
}

impl Masks {
    fn apply(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => {
                let mut text = text.clone();
                for (from, to) in &self.replacements {
                    text = text.replace(from.as_str(), to);
                }
                Value::String(self.ids.replace_all(&text, "<id>").to_string())
            }
            Value::Array(items) => Value::Array(items.iter().map(|item| self.apply(item)).collect()),
            Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), self.apply(value))).collect()),
            other => other.clone(),
        }
    }
}

async fn step(check: &mut Check<'_>, masks: &Masks, method: &str, path: &str, body: Option<Value>) -> Value {
    let side = check.side();
    let (status, answer) = check.server.call(side, method, path, body.as_ref()).await;
    check.observe(&format!("{method} {path}"), body.map(|body| masks.apply(&body)), (status, masks.apply(&answer)));
    answer
}

async fn rows(check: &mut Check<'_>, masks: &Masks, db: &sqlx::PgPool, label: &str, sql: &str) {
    let rows = rows_json(db, sql).await;
    check.observe(label, None, (200, masks.apply(&rows)));
}

const PROJECTS: &str = "select name, slug, organization, sort_order, external_source, external_id, workspace_count,
       open_workspace_count, last_active_at from projects order by sort_order, name";
const REPOS: &str = "select p.slug, r.name, r.mirror_path, r.remote_url, r.source_path, r.default_branch
  from repos r join projects p on p.id = r.project_id order by p.slug, r.name";
const WORKSTREAMS: &str = "select w.external_id, w.title, w.status, w.branch, w.base_branch, w.objective, w.external_source,
       w.imported_session, w.external_path, w.stats, w.repo_id is not null as has_repo,
       case when w.created_at < now() - interval '1 hour' then w.created_at end as created_at, p.slug as project
  from workstreams w join projects p on p.id = w.project_id order by w.external_id";
const EVENTS: &str = "select w.external_id, e.type, e.actor_id, e.payload,
       case when e.type in ('user.message', 'agent.message') then e.created_at end as created_at
  from events e join workstreams w on w.id = e.workstream_id order by e.seq";
const ATTACHMENTS: &str = "select w.external_id, a.name, a.mime_type, a.size, a.storage, a.sha256, a.task_id, a.run_id
  from attachments a join workstreams w on w.id = a.workstream_id order by w.external_id, a.name, a.sha256";

#[tokio::test(flavor = "multi_thread")]
async fn conductor_imports_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    checkout(&root, "warsaw", true);
    checkout(&root, "lima", false);
    std::fs::create_dir_all(root.join("main-checkout/.git")).unwrap();
    let fixture = Fixture { db: root.join("conductor.db"), root: root.clone() };
    // A home of its own, so a Conductor installed on this machine is never read.
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let home = home.display().to_string();
    let data_dir = database.data_dir();
    let masks = Masks {
        replacements: vec![(data_dir.display().to_string(), "<data>"), (root.display().to_string(), "<fixture>")],
        ids: Regex::new(r"(proj|repo|ws|att)_[0-9a-f]{10}").unwrap(),
    };
    let conductor_db = fixture.db.display().to_string();
    let envs = [("CONDUCTOR_DB_PATH", conductor_db.as_str()), ("HOME", home.as_str())];
    let server = start_with(&data_dir, &database.url, &envs).await;
    let db = database.pool().await;
    sqlx::raw_sql(
        "insert into projects (id, name, slug, sort_order) values ('proj_existing', 'Existing', 'existing', 0), ('proj_taken', 'Taken', 'back-office', 1);
         insert into repos (id, project_id, name, mirror_path, remote_url, default_branch) values
           ('repo_existing', 'proj_existing', 'existing', '/tmp/existing', 'https://github.com/acme/existing', 'main')",
    )
    .execute(&db)
    .await
    .unwrap();

    let mut check = Check::new(&server, GROUP);
    step(&mut check, &masks, "GET", "/api/import/conductor", None).await;
    fixture.create();
    step(&mut check, &masks, "GET", "/api/import/conductor", None).await;

    let import = |payload: Value| Some(command("project.importConductor", payload));
    step(&mut check, &masks, "POST", "/api/commands", import(json!({ "externalIds": ["r_unknown", "r_dup"] }))).await;
    step(&mut check, &masks, "POST", "/api/commands", import(json!({ "externalIds": ["r_app", "r_notes", "r_dup", "r_unknown"] }))).await;
    rows(&mut check, &masks, &db, "projects", PROJECTS).await;
    rows(&mut check, &masks, &db, "repositories", REPOS).await;
    rows(&mut check, &masks, &db, "workstreams", WORKSTREAMS).await;
    rows(&mut check, &masks, &db, "events", EVENTS).await;
    rows(&mut check, &masks, &db, "attachments", ATTACHMENTS).await;
    // Everything else that is available, but not the hidden repository.
    step(&mut check, &masks, "POST", "/api/commands", import(json!({}))).await;
    step(&mut check, &masks, "POST", "/api/commands", import(json!({}))).await;
    step(&mut check, &masks, "GET", "/api/import/conductor", None).await;

    // Conductor moves on: a new workspace, a status change, a reopened one and a session switch.
    let conn = fixture.open();
    conn.execute_batch(
        "insert into workspaces (local_id, repository_id, directory_name, branch, state, derived_status, updated_at) values
           ('w_new', 'r_app', 'kyiv', 'dev/kyiv', 'ready', 'backlog', '2026-11-09T01:00:00.000Z');
         update workspaces set manual_status = 'done', updated_at = '2026-11-09T02:00:00.000Z' where local_id = 'w_review';
         update workspaces set active_session_id = 's_a' where local_id = 'w_progress';
         insert into session_messages (id, session_id, role, content, created_at, sent_at) values
           ('m10', 's_d', 'user', 'Start here', '2026-11-09T00:00:00.000Z', '2026-11-09T00:00:00.000Z');",
    )
    .unwrap();
    drop(conn);
    let sync = |payload: Value| Some(command("project.syncConductor", payload));
    step(&mut check, &masks, "POST", "/api/commands", sync(json!({ "projectIds": ["proj_existing"] }))).await;
    step(&mut check, &masks, "POST", "/api/commands", sync(json!({}))).await;
    step(&mut check, &masks, "POST", "/api/commands", sync(json!({}))).await;
    rows(&mut check, &masks, &db, "workstreams after syncing", WORKSTREAMS).await;
    rows(&mut check, &masks, &db, "events after syncing", EVENTS).await;
    rows(&mut check, &masks, &db, "projects after syncing", PROJECTS).await;

    // A workstream imported before history existed, and a branch with runs of its own.
    sqlx::raw_sql(
        "update workstreams set status = 'queued' where external_id = 'w_empty';
         delete from events where workstream_id = (select id from workstreams where external_id = 'w_empty');
         insert into tasks (id, workstream_id, title) select 'task_run', id, 'Run' from workstreams where external_id = 'w_progress';
         insert into runs (id, task_id, workstream_id, adapter, status) select 'run_own', 'task_run', id, 'scripted', 'completed' from workstreams where external_id = 'w_progress';",
    )
    .execute(&db)
    .await
    .unwrap();
    let conn = fixture.open();
    conn.execute_batch(
        "insert into workspaces (local_id, repository_id, directory_name, branch, state, derived_status, updated_at) values
           ('w_boot', 'r_side', 'boot', 'boot-branch', 'ready', 'in-review', '2026-11-10T01:00:00.000Z');
         update workspaces set derived_status = 'in-review' where local_id = 'w_progress';",
    )
    .unwrap();
    drop(conn);

    // The control plane reconciles every imported project when it starts.
    let Check { mode, steps, recorded, failures, .. } = check;
    drop(server);
    let server: Server = start_with(&data_dir, &database.url, &envs).await;
    let mut check = Check { server: &server, group: GROUP, mode, steps, recorded, failures };
    rows(&mut check, &masks, &db, "workstreams after a restart", WORKSTREAMS).await;
    rows(&mut check, &masks, &db, "events after a restart", EVENTS).await;
    rows(&mut check, &masks, &db, "projects after a restart", PROJECTS).await;
    let failures = check.finish();

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
