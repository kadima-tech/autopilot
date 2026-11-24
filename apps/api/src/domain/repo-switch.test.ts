import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { openMemoryDb } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { WorkstreamTurnSource } from "./chat/sources/workstream";
import { CommandService } from "./commands";
import { discoveryFromRow } from "./discovery";
import { checkRepoSwitch, repoSwitchOf, repoSwitchPrompt, type ProjectRepo } from "./repo-switch";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";

const run = promisify(execFile);
type Row = Record<string, any>;

const REPOS: ProjectRepo[] = [
  { id: "repo_hub", name: "open-gta2", remoteUrl: "https://forge.test/acme/open-gta2.git" },
  { id: "repo_launcher", name: "lan-launcher", remoteUrl: null },
];
const RUN = { id: "run_1", mode: "work", repo_switch: null };
const WS = { id: "ws_1", repo_id: "repo_hub", pr_url: null };

test("the brief lists the project's repositories and how to move, only when there is somewhere to go", () => {
  const prompt = repoSwitchPrompt(REPOS, "repo_hub");
  assert.match(prompt, /## Repositories/);
  assert.match(prompt, /- open-gta2 \(https:\/\/forge\.test\/acme\/open-gta2\.git\) — this checkout/);
  assert.match(prompt, /- lan-launcher\n/);
  assert.match(prompt, /autopilot repo switch <repository name> --reason/);
  assert.match(prompt, /do not record discovery as blocked for it/);
  assert.equal(repoSwitchPrompt(REPOS.slice(0, 1), "repo_hub"), "");
  assert.equal(repoSwitchPrompt([], null), "");
});

test("a switch names another repository of the project, by name or id", () => {
  const byName = checkRepoSwitch({ repo: "LAN-Launcher", reason: " ticket targets the launcher " }, { repos: REPOS, run: RUN, ws: WS, now: new Date(0) });
  assert.deepEqual(byName, {
    ok: true,
    request: {
      repoId: "repo_launcher",
      repoName: "lan-launcher",
      fromRepoId: "repo_hub",
      fromRepoName: "open-gta2",
      reason: "ticket targets the launcher",
      requestedAt: new Date(0).toISOString(),
    },
  });
  const byId = checkRepoSwitch({ repo: "repo_launcher" }, { repos: REPOS, run: RUN, ws: WS });
  assert.equal(byId.ok && byId.request.repoId, "repo_launcher");
});

test("a switch is refused when it cannot be a clean move", () => {
  const error = (input: Row, context: Partial<{ run: Row; ws: Row }> = {}) => {
    const checked = checkRepoSwitch(input, { repos: REPOS, run: context.run ?? RUN, ws: context.ws ?? WS });
    return checked.ok ? "" : checked.error;
  };
  assert.match(error({}), /Name the repository/);
  assert.match(error({ repo: "open-worms" }), /not a repository of this project \(it has: open-gta2, lan-launcher\).*record discovery as blocked/);
  assert.match(error({ repo: "open-gta2" }), /already in open-gta2/);
  assert.match(error({ repo: "lan-launcher" }, { ws: { ...WS, pr_url: "https://forge.test/pr/1" } }), /already has a pull request/);
  assert.match(error({ repo: "lan-launcher" }, { run: { ...RUN, mode: "conflict_fix" } }), /conflict-fix run/);
  assert.match(error({ repo: "lan-launcher" }, { run: { ...RUN, repo_switch: { repoId: "repo_launcher" } } }), /already asked/);
});

test("the stored request reads back, and a run without one has none", () => {
  assert.equal(repoSwitchOf({ repo_switch: null }), null);
  assert.equal(repoSwitchOf({ repo_switch: "not json" }), null);
  assert.equal(repoSwitchOf({ repo_switch: '{"repoId":"r","repoName":"web"}' })?.repoName, "web");
});

async function gitRepo(root: string, name: string): Promise<string> {
  const dir = path.join(root, name);
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };
  await run("git", ["init", "-q", "-b", "main", dir], { env });
  await writeFile(path.join(dir, "README.md"), `# ${name}\n`);
  await run("git", ["-C", dir, "add", "-A"], { env });
  await run("git", ["-C", dir, "commit", "-qm", "base"], { env });
  return dir;
}

/** A project with two repositories and an engineering ticket started in the wrong one. */
async function fixture(t: { after(fn: () => Promise<void>): void }, repoCount = 2) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-repo-switch-"));
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const repos = new RepoManager(path.join(root, "data"));
  const commands = new CommandService(db, store, repos, {} as AppUpdater);
  commands.attachHub({ wake: () => undefined, releaseWorkspaces: () => undefined } as unknown as Parameters<CommandService["attachHub"]>[0]);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','LAN Games','lan',$1::jsonb)`, [
    JSON.stringify({ planning: { autonomy: "delegate" } }),
  ]);
  const names = ["open-gta2", "lan-launcher"].slice(0, repoCount);
  for (const [index, name] of names.entries()) {
    const id = index === 0 ? "repo_hub" : "repo_launcher";
    await db.rows(
      `insert into repos (id, project_id, name, mirror_path, source_path, default_branch, sort_order) values ($1,'proj_1',$2,$3,$4,'main',$5)`,
      [id, name, repos.mirrorPath(id), await gitRepo(root, name), index],
    );
  }
  await db.rows(`insert into runtimes (id, name, status, token, capabilities) values ('rt_1','test','online','token',$1::jsonb)`, [
    JSON.stringify({ adapters: ["scripted"] }),
  ]);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, worker_adapter)
     values ('ptask_1','proj_1','Add Worms to the launcher','Support Worms in lan-launcher.','planned',0,'scripted')`,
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

test("an agent in the wrong repository moves the ticket, and it starts again in the right one", async (t) => {
  const f = await fixture(t);
  const started = await f.commands.startProjectTask("ptask_1", "user_1", "board", { repoId: "repo_hub" });
  assert.equal(started.ok, true, started.error);
  const oldWs = String((started.result as Row).workstreamId);

  const lease = await f.claim();
  assert.ok(lease, "the run is leased");
  assert.ok(lease.chat?.toolGrants.some((grant) => grant.id === "repo.switch"), "the switch is offered");
  assert.match(lease.task.objective, /## Repositories[\s\S]*- open-gta2 — this checkout[\s\S]*- lan-launcher/);
  const token = lease.tools!.token;

  const unknown = await f.commands.switchRepoTool({ token, input: { repo: "open-worms" } });
  assert.equal(unknown.ok, false);
  const switched = await f.commands.switchRepoTool({ token, input: { repo: "lan-launcher", reason: "The ticket targets lan-launcher." } });
  assert.equal(switched.ok, true, switched.error);
  assert.match(String((switched.result as Row).message), /starts again in lan-launcher\. Stop now/);
  const again = await f.commands.switchRepoTool({ token, input: { repo: "lan-launcher" } });
  assert.match(String(again.error), /already asked/);

  await f.commands.completeRun(lease.runId, "completed", "Wrong repository; switching.", undefined);

  const old = (await f.db.one<Row>(`select archived, pr_url from workstreams where id = $1`, [oldWs]))!;
  assert.equal(old.archived, true, "the wrong-repository workstream is closed");
  assert.equal(old.pr_url, null, "and opens no pull request");
  const next = await f.db.one<Row>(
    `select id, repo_id, objective from workstreams where project_task_id = 'ptask_1' and archived = false`,
  );
  assert.ok(next, "the ticket has a new workstream");
  assert.equal(next.repo_id, "repo_launcher");
  assert.match(String(next.objective), /moved here from open-gta2 because: The ticket targets lan-launcher\./);
  const said = await f.db.rows<Row>(`select payload from events where workstream_id = $1 and type = 'run.progress'`, [oldWs]);
  assert.ok(
    said.some((row) => /Moved from open-gta2 to lan-launcher/.test(String((typeof row.payload === "string" ? JSON.parse(row.payload) : row.payload).message))),
    "the old workstream says where the work went",
  );

  // The restarted run discovers again, in the right repository.
  const second = await f.claim();
  assert.ok(second);
  assert.equal(second.workstreamId, next.id);
  assert.match(second.task.objective, /- lan-launcher — this checkout/);
  assert.match(second.task.objective, /## Discovery comes first/);
  const ticket = (await f.db.one<Row>(`select * from project_tasks where id = 'ptask_1'`))!;
  assert.equal(discoveryFromRow(ticket)?.workstreamId, next.id);
});

test("a cancelled run keeps its workstream where it is", async (t) => {
  const f = await fixture(t);
  const started = await f.commands.startProjectTask("ptask_1", "user_1", "board", { repoId: "repo_hub" });
  const oldWs = String((started.result as Row).workstreamId);
  const lease = (await f.claim())!;
  await f.commands.switchRepoTool({ token: lease.tools!.token, input: { repo: "lan-launcher" } });
  await f.commands.completeRun(lease.runId, "cancelled", "", "stopped by user");
  assert.equal((await f.db.one<Row>(`select archived from workstreams where id = $1`, [oldWs]))!.archived, false);
  const count = await f.db.one<Row>(`select count(*)::int as n from workstreams where project_task_id = 'ptask_1'`);
  assert.equal(Number(count?.n), 1);
});

test("a project with one repository does not offer the switch", async (t) => {
  const f = await fixture(t, 1);
  const started = await f.commands.startProjectTask("ptask_1", "user_1", "board");
  assert.equal(started.ok, true, started.error);
  const lease = (await f.claim())!;
  assert.ok(!lease.chat?.toolGrants.some((grant) => grant.id === "repo.switch"));
  assert.doesNotMatch(lease.task.objective, /## Repositories/);
  const refused = await f.commands.switchRepoTool({ token: lease.tools!.token, input: { repo: "open-gta2" } });
  assert.equal(refused.ok, false);
});
