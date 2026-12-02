import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { VIRTUAL_DESKTOP_LINUX_IMAGE } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { WorkstreamTurnSource } from "./chat/sources/workstream";
import { CommandService } from "./commands";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { workstreamDesktop, type DesktopHub } from "./virtual-desktop";
import { advertisedDesktopKinds } from "./worker-hub";

const run = promisify(execFile);

type DesktopCall = Parameters<DesktopHub["desktopExec"]>[0];

/** A project with one repository and a ticket, its virtual desktop set as given, and a hub that records desktop calls. */
async function fixture(t: { after(fn: () => Promise<void>): void }, virtualDesktop?: Record<string, unknown>) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-desktop-"));
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const repos = new RepoManager(path.join(root, "data"));
  const commands = new CommandService(db, store, repos, {} as AppUpdater);
  const calls: DesktopCall[] = [];
  const hub = {
    wake: () => undefined,
    releaseWorkspaces: () => undefined,
    desktopExec: async (input: DesktopCall) => {
      calls.push(input);
      return input.op === "screenshot"
        ? { ok: true, detail: "Captured", output: "Captured", screenshot: { name: "desktop-1.png", mimeType: "image/png", data: "iVBORw0KGgo=" } }
        : { ok: true, detail: `did ${input.op}`, output: `did ${input.op}` };
    },
  };
  commands.attachHub(hub as unknown as Parameters<CommandService["attachHub"]>[0]);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Desk','desk',$1::jsonb)`, [
    JSON.stringify({ planning: { autonomy: "delegate" }, ...(virtualDesktop ? { virtualDesktop } : {}) }),
  ]);
  const dir = path.join(root, "app");
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };
  await run("git", ["init", "-q", "-b", "main", dir], { env });
  await writeFile(path.join(dir, "README.md"), "# app\n");
  await run("git", ["-C", dir, "add", "-A"], { env });
  await run("git", ["-C", dir, "commit", "-qm", "base"], { env });
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch, sort_order) values ('repo_1','proj_1','app',$1,$2,'main',0)`,
    [repos.mirrorPath("repo_1"), dir],
  );
  await db.rows(`insert into runtimes (id, name, status, token, capabilities) values ('rt_1','test','online','token',$1::jsonb)`, [
    JSON.stringify({ adapters: ["scripted"] }),
  ]);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, worker_adapter)
     values ('ptask_1','proj_1','Test the app','Click through the app.','planned',0,'scripted')`,
  );
  const turns = new WorkstreamTurnSource(db, store, commands, repos, "http://127.0.0.1:0");
  const lease = async () => {
    const started = await commands.startProjectTask("ptask_1", "user_1", "board");
    assert.equal(started.ok, true, started.error);
    const first = await turns.claimNext("rt_1", ["scripted"]);
    if (first) return first;
    await commands.preparationSettled();
    const second = await turns.claimNext("rt_1", ["scripted"]);
    assert.ok(second, "the run is leased");
    return second;
  };
  return { db, commands, calls, lease };
}

test("a project that did not turn the desktop on runs as before: no tool, no brief", async (t) => {
  const f = await fixture(t);
  const lease = await f.lease();
  assert.ok(!lease.chat?.toolGrants.some((grant) => grant.id === "desktop"));
  assert.doesNotMatch(lease.task.objective, /virtual desktop/);
  const refused = await f.commands.desktopTool({ token: lease.tools!.token, op: "start", body: {} });
  assert.equal(refused.ok, false);
  assert.equal(f.calls.length, 0, "nothing reaches the computer");
});

test("a project that turned it on gets the tool, and calls reach the run's computer", async (t) => {
  const f = await fixture(t, { enabled: true });
  const lease = await f.lease();
  assert.ok(lease.chat?.toolGrants.some((grant) => grant.id === "desktop"), "the desktop tool is granted");
  assert.match(lease.task.objective, /## Test in a virtual desktop/);
  assert.match(lease.task.objective, /rather than falling back to the user's computer/);

  const started = await f.commands.desktopTool({ token: lease.tools!.token, op: "start", body: {} });
  assert.equal(started.ok, true, started.error);
  const clicked = await f.commands.desktopTool({ token: lease.tools!.token, op: "click", body: { x: 10, y: 20, double: true, command: "rm -rf /" } });
  assert.equal(clicked.ok, true);
  const shot = await f.commands.desktopTool({ token: lease.tools!.token, op: "screenshot", body: {} });
  assert.equal(shot.ok, true);
  assert.equal((shot as unknown as { result: { screenshot: { name: string } } }).result.screenshot.name, "desktop-1.png");

  assert.deepEqual(
    f.calls.map((call) => [call.op, call.runtimeId, call.runId === String(lease.runId), call.kind, call.image]),
    [
      ["start", "rt_1", true, "container", VIRTUAL_DESKTOP_LINUX_IMAGE],
      ["click", "rt_1", true, "container", VIRTUAL_DESKTOP_LINUX_IMAGE],
      ["screenshot", "rt_1", true, "container", VIRTUAL_DESKTOP_LINUX_IMAGE],
    ],
  );
  assert.deepEqual(f.calls[1]!.args, { x: 10, y: 20, double: true }, "an operation carries only its own arguments");

  const unknown = await f.commands.desktopTool({ token: lease.tools!.token, op: "format", body: {} });
  assert.equal(unknown.ok, false);
});

test("the project's kind and image reach the computer, and the brief matches the kind", async (t) => {
  const f = await fixture(t, { enabled: true, kind: "macos", image: "example/mac:1", linuxImage: "example/linux:1" });
  const lease = await f.lease();
  assert.match(lease.task.objective, /throwaway macOS virtual machine/);
  assert.match(lease.task.objective, /At most 2 macOS desktops/);
  const started = await f.commands.desktopTool({ token: lease.tools!.token, op: "start", body: {} });
  assert.equal(started.ok, true, started.error);
  assert.deepEqual([f.calls[0]!.kind, f.calls[0]!.image], ["macos", "example/mac:1"]);
});

test("a Linux desktop's brief says it runs Linux and has no fixed limit", async (t) => {
  const f = await fixture(t, { enabled: true, kind: "microvm" });
  const lease = await f.lease();
  assert.match(lease.task.objective, /its own lightweight virtual machine/);
  assert.match(lease.task.objective, /It runs Linux/);
  assert.match(lease.task.objective, /no fixed limit/);
  assert.doesNotMatch(lease.task.objective, /At most 2 macOS/);
});

test("turning the desktop off applies to a run already under way", async (t) => {
  const f = await fixture(t, { enabled: true, image: "example/guest:1" });
  const lease = await f.lease();
  await f.db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [
    JSON.stringify({ planning: { autonomy: "delegate" }, virtualDesktop: { enabled: false } }),
  ]);
  const refused = await f.commands.desktopTool({ token: lease.tools!.token, op: "start", body: {} });
  assert.equal(refused.ok, false);
  assert.match(String((refused as { error: string }).error), /turned off for this project/);
  // Stopping still reaches the computer, so a running desktop can be cleaned up.
  const stopped = await f.commands.desktopTool({ token: lease.tools!.token, op: "stop", body: {} });
  assert.equal(stopped.ok, true);
  assert.deepEqual(f.calls.map((call) => call.op), ["stop"]);
});

test("a worker's desktop kinds: none without the capability, macOS only from a worker that predates kinds", () => {
  assert.deepEqual(advertisedDesktopKinds(undefined), []);
  assert.deepEqual(advertisedDesktopKinds({ desktop: false, desktopKinds: ["container"] }), []);
  assert.deepEqual(advertisedDesktopKinds({ desktop: true }), ["macos"]);
  assert.deepEqual(advertisedDesktopKinds({ desktop: true, desktopKinds: ["container", "microvm", "vmware"] }), ["container", "microvm"]);
});

test("the brief tells a Linux run to leave the app open for the user and a macOS run it is deleted", async (t) => {
  const linux = await (await fixture(t, { enabled: true })).lease();
  assert.match(linux.task.objective, /suspended and kept for the user/);
  assert.match(linux.task.objective, /do not `stop` the desktop/);
  const mac = await (await fixture(t, { enabled: true, kind: "macos" })).lease();
  assert.match(mac.task.objective, /deleted when this run ends/);
});

test("the agent's tool never takes a viewer operation", async (t) => {
  const f = await fixture(t, { enabled: true });
  const lease = await f.lease();
  for (const op of ["frame", "input", "resume", "release"]) {
    assert.equal((await f.commands.desktopTool({ token: lease.tools!.token, op, body: {} })).ok, false, op);
  }
  assert.equal(f.calls.length, 0);
});

test("the user's viewer reads, opens and drives the kept desktop on the computer that ran the work", async (t) => {
  const f = await fixture(t, { enabled: true, kind: "microvm" });
  const lease = await f.lease();
  const workstreamId = String(
    (await f.db.one<{ workstream_id: string }>(`select workstream_id from runs where id = $1`, [String(lease.runId)]))!.workstream_id,
  );
  await f.db.rows(`update runs set runtime_id = 'rt_1' where id = $1`, [String(lease.runId)]);
  const calls: DesktopCall[] = [];
  const hub: DesktopHub = {
    desktopExec: async (input) => {
      calls.push(input);
      if (input.op === "frame") return { ok: true, detail: "1440×900", screenshot: { name: "desktop.png", mimeType: "image/png", data: "iVBORw0KGgo=" } };
      if (input.op === "state") return { ok: true, detail: "The desktop is suspended; open it to try the work.", output: '{"state":"suspended"}' };
      if (input.op === "resume") return { ok: true, detail: "The desktop is open.", output: '{"state":"running"}' };
      return { ok: true, detail: `did ${input.op}` };
    },
  };

  assert.deepEqual(await workstreamDesktop(f.db, hub, workstreamId, "state"), {
    ok: true,
    state: "suspended",
    detail: "The desktop is suspended; open it to try the work.",
  });
  assert.equal(((await workstreamDesktop(f.db, hub, workstreamId, "resume")) as { state: string }).state, "running");
  const frame = await workstreamDesktop(f.db, hub, workstreamId, "frame");
  assert.ok("frame" in frame && frame.frame.subarray(1, 4).toString() === "PNG");
  const sent = await workstreamDesktop(f.db, hub, workstreamId, "input", { events: [{ type: "pointer", x: 3, y: 4, buttons: 1 }, { type: "key", key: "ctrl+a" }] });
  assert.equal(sent.ok, true);

  assert.deepEqual(
    calls.map((call) => [call.op, call.runtimeId, call.runId, call.workstreamId]),
    ["state", "resume", "frame", "input"].map((op) => [op, "rt_1", "", workstreamId]),
  );
  assert.equal(calls[3]!.args.events instanceof Array, true);

  const bad = await workstreamDesktop(f.db, hub, workstreamId, "input", { events: [{ type: "exec", command: "rm -rf /" }] });
  assert.deepEqual([bad.ok, (bad as { status: number }).status], [false, 400]);
  assert.equal(calls.length, 4, "an event the viewer does not send never reaches the computer");
  assert.deepEqual(await workstreamDesktop(f.db, hub, "ws_missing", "state"), { ok: false, status: 404, error: "Unknown workstream" });
  const offline = await workstreamDesktop(f.db, null, workstreamId, "state");
  assert.equal((offline as { state: string }).state, "unavailable");
  assert.equal((await workstreamDesktop(f.db, null, workstreamId, "resume")).ok, false);
});
