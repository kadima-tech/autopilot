import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { parseCommand } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { WorkstreamTurnSource } from "./chat/sources/workstream";
import { configureAttachmentStore } from "./attachments";
import { CommandService } from "./commands";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";

const run = promisify(execFile);
type Row = Record<string, any>;

const TICKET_BODY = "The capture command must show the selected cards. Acceptance: a screenshot of the board in selection mode.";
const PM_OBJECTIVE = "Deliver the outcome and acceptance criteria on the ticket (GitHub #667).";
/** One white pixel, so the attachment is a real image. */
const PIXEL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";

async function gitRepo(root: string): Promise<string> {
  const dir = path.join(root, "app");
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };
  await run("git", ["init", "-q", "-b", "main", dir], { env });
  await writeFile(path.join(dir, "README.md"), "# app\n");
  await run("git", ["-C", dir, "add", "-A"], { env });
  await run("git", ["-C", dir, "commit", "-qm", "base"], { env });
  return dir;
}

/** A project with one repository and a ticket the PM starts with its own short objective. */
async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-continued-"));
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const repos = new RepoManager(path.join(root, "data"));
  configureAttachmentStore(path.join(root, "attachments"));
  const commands = new CommandService(db, store, repos, {} as AppUpdater);
  commands.attachHub({ wake: () => undefined, releaseWorkspaces: () => undefined, cancelRun: () => undefined } as unknown as Parameters<
    CommandService["attachHub"]
  >[0]);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Autopilot','autopilot',$1::jsonb)`, [
    JSON.stringify({ planning: { autonomy: "delegate" } }),
  ]);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch, sort_order) values ('repo_1','proj_1','app',$1,$2,'main',0)`,
    [repos.mirrorPath("repo_1"), await gitRepo(root)],
  );
  await db.rows(`insert into runtimes (id, name, status, token, capabilities) values ('rt_1','test','online','token',$1::jsonb)`, [
    JSON.stringify({ adapters: ["scripted"] }),
  ]);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, worker_adapter, kind)
     values ('ptask_1','proj_1','Tickets selected on the board show up as references',$1,'planned',0,'scripted','feature')`,
    [TICKET_BODY],
  );
  const turns = new WorkstreamTurnSource(db, store, commands, repos, "http://127.0.0.1:0");
  const claim = async () => {
    // The first claim prepares the mirror; the next one leases.
    const first = await turns.claimNext("rt_1", ["scripted"]);
    if (first) return first;
    await commands.preparationSettled();
    return turns.claimNext("rt_1", ["scripted"]);
  };
  return { db, commands, claim };
}

test("a run of a ticket started with the PM's own objective is told the ticket itself", async (t) => {
  const f = await fixture(t);
  const started = await f.commands.startProjectTask("ptask_1", "pm", "delegate", { repoId: "repo_1", objective: PM_OBJECTIVE });
  assert.equal(started.ok, true, started.error);
  const lease = await f.claim();
  assert.ok(lease, "the run is leased");
  assert.match(lease.task.objective, new RegExp(PM_OBJECTIVE.replace(/[()#.]/g, "\\$&")));
  assert.ok(lease.task.objective.includes(TICKET_BODY), `the ticket's description reaches the run:\n${lease.task.objective}`);
});

test("a continued workstream gets the ticket, where it came from and the images its source was given", async (t) => {
  const f = await fixture(t);
  const started = await f.commands.startProjectTask("ptask_1", "pm", "delegate", { repoId: "repo_1", objective: PM_OBJECTIVE });
  assert.equal(started.ok, true, started.error);
  const source = String((started.result as Row).workstreamId);
  const first = await f.claim();
  assert.ok(first, "the first run is leased");
  const sent = await f.commands.messageWorkstream(source, "Use this screenshot of the board.", [
    { name: "board.png", mimeType: "image/png", data: PIXEL },
  ], "user_1");
  assert.equal(sent.ok, true, sent.error);
  await f.db.rows(`update runs set status = 'completed', finished_at = now() where workstream_id = $1`, [source]);

  const forked = await f.commands.execute(
    parseCommand({ type: "workstream.forkTranscript", payload: { workstreamId: source } } as any),
    "user_1",
  );
  assert.equal(forked.ok, true, forked.error);
  const continued = String((forked.result as Row).workstreamId);
  const lease = await f.claim();
  assert.ok(lease, "the continued run is leased");
  assert.equal(lease.workstreamId, continued);
  const objective = lease.task.objective;
  assert.ok(objective.includes(TICKET_BODY), `the continued run reads the ticket:\n${objective}`);
  assert.ok(objective.includes(source), `the continued run names the workstream it came from:\n${objective}`);
  assert.deepEqual(
    (lease.task.attachments ?? []).map((attachment: Row) => attachment.name),
    ["board.png"],
    "the images the source was given come along",
  );
});
