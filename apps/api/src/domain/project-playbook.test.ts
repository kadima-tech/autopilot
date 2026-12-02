import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { parseCommand } from "@autopilot/contracts";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import {
  keepPlaybookRecords,
  playbookPrompt,
  playbookRecordPrompt,
  playbookRecords,
  projectPlaybook,
} from "./project-playbook";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { resolveLeaseToolGrants } from "./tools";
import { liveToolGrants, revokeToolGrant, storedTool } from "./testing";
import { openMemoryDb } from "../db/testing";

type Row = Record<string, any>;

const SOURCE = { runId: "run_1", workstreamId: "ws_1", at: "2026-11-19T10:00:00.000Z" };
const CAPTURE = "app --capture {out} --screen {route}";

test("an operator's change to an entry clears its agent mark; untouched entries keep theirs", () => {
  const configuration = {
    playbook: { capture: CAPTURE, test: "pnpm test", recorded: { capture: { by: "agent", ...SOURCE }, test: { by: "agent", ...SOURCE } } },
  };
  // The client sends the playbook back with one entry edited and no marks at all.
  const saved = keepPlaybookRecords(configuration, { playbook: { capture: CAPTURE, test: "pnpm test --all", rules: "Be kind." } });
  assert.deepEqual(Object.keys(playbookRecords(saved)), ["capture"]);
  assert.deepEqual(projectPlaybook(saved), { test: "pnpm test --all", capture: CAPTURE, rules: "Be kind." });

  // A client cannot invent a mark, and removing an entry removes its mark.
  const forged = keepPlaybookRecords({}, { playbook: { test: "x", recorded: { test: { by: "agent", runId: "r", at: "now" } } } });
  assert.deepEqual(playbookRecords(forged), {});
  assert.deepEqual(playbookRecords(keepPlaybookRecords(configuration, { playbook: { test: "pnpm test" } })), { test: { by: "agent", ...SOURCE } });

  // A save that never had a playbook gains none.
  assert.deepEqual(keepPlaybookRecords({ harness: 1 }, { harness: 2 }), { harness: 2 });
});

test("the prompt carries the playbook and an entry's note, and nothing when there is no playbook", () => {
  assert.equal(playbookPrompt(projectPlaybook({})), "");
  const configuration = {
    playbook: { test: "pnpm test", capture: CAPTURE, recorded: { capture: { by: "agent", ...SOURCE, note: "Web previews are drawn in." } } },
  };
  const prompt = playbookPrompt(projectPlaybook(configuration), playbookRecords(configuration));
  assert.match(prompt, /### Run the tests\npnpm test\n\n### Take a screenshot\napp --capture \{out\} --screen \{route\}\nNote: Web previews are drawn in\./);
  // The marks themselves are for the user, not the prompt.
  assert.doesNotMatch(prompt, /run_1|recorded/);
});

test("the run is told which entries the project lacks, and how to record one", () => {
  const empty = playbookRecordPrompt({});
  assert.match(empty, /has no run, test, capture entry yet/);
  assert.match(empty, /autopilot playbook set capture --command/);
  assert.match(empty, /must work with the screen locked or asleep/);
  assert.match(playbookRecordPrompt({ run: "a", test: "b" }), /has no capture entry yet/);
  assert.match(playbookRecordPrompt({ run: "a", test: "b", capture: "c {out}" }), /has run, test and capture entries/);
});

/** A project with one leased engineering run. */
async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Shop','shop','{"playbook":{"test":"pnpm test"}}')`);
  await db.rows(`insert into projects (id, name, slug) values ('proj_2','Other','other')`);
  await db.rows(
    `insert into workstreams (id, project_id, title, status, branch, base_branch) values ('ws_1','proj_1','Checkout','running','agent/checkout','main')`,
  );
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1','ws_1','Checkout')`);
  await db.rows(`insert into runs (id, task_id, workstream_id, status, adapter) values ('run_1','task_1','ws_1','running','claude')`);
  await db.rows(
    `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token) values ('lease_1','run_1','rt_1',1, now() + interval '1 hour','run-token')`,
  );
  const commands = new CommandService(db, new EventStore(db), new RepoManager(path.join(os.tmpdir(), "autopilot-playbook")), {} as AppUpdater);
  /** `autopilot playbook set`, as the Rust server writes the entry and its mark. */
  const record = (input: { field: string; command: string }) =>
    db.rows(
      `update projects set configuration = jsonb_set(jsonb_set(configuration, array['playbook', $2::text], to_jsonb($3::text)), '{playbook,recorded}',
         coalesce(configuration->'playbook'->'recorded', '{}'::jsonb) || jsonb_build_object($2::text, $4::jsonb)) where id = $1`,
      ["proj_1", input.field, input.command, JSON.stringify({ by: "agent", ...SOURCE })],
    );
  const configuration = async (id = "proj_1") => (await db.one<Row>(`select configuration from projects where id = $1`, [id]))!.configuration;
  return { db, commands, record, configuration };
}

test("an operator's project.update keeps the marks of entries it did not change", async (t) => {
  const f = await fixture(t);
  await f.record({ field: "capture", command: CAPTURE });
  await f.record({ field: "build", command: "pnpm build" });
  const update = (playbook: Record<string, unknown>) =>
    f.commands.execute(parseCommand({ type: "project.update", payload: { projectId: "proj_1", configuration: { playbook } } } as any), "Sam Rivera");

  assert.equal((await update({ test: "pnpm test", capture: CAPTURE, build: "pnpm build:all" })).ok, true);
  const stored = await f.configuration();
  assert.deepEqual(Object.keys(playbookRecords(stored)), ["capture"]);
  assert.equal(projectPlaybook(stored).build, "pnpm build:all");
});

test("the tool is an engineering run's, and a revoked grant leaves it out of the lease", async (t) => {
  const f = await fixture(t);
  assert.deepEqual(await liveToolGrants(f.db, "playbook.record"), ["role:engineering"]);
  const live = (await storedTool(f.db, "playbook.record")).grants.filter((grant) => !grant.revokedAt);

  const endpoints = { "playbook.record": "http://api/api/agent/tools/playbook", "image.add": "http://api/api/agent/tools/attach-image" };
  const lease = (role: "engineering" | "pm") =>
    resolveLeaseToolGrants(f.db, { projectId: "proj_1", role, apiBaseUrl: "http://api", endpoints });
  assert.deepEqual((await lease("engineering")).grants.map((grant) => grant.id).sort(), ["image.add", "playbook.record"]);
  // A PM turn is not an engineering run in a checkout: it has no such verb.
  assert.ok(!(await lease("pm")).grants.some((grant) => grant.id === "playbook.record"));

  await revokeToolGrant(f.db, live[0]!.id);
  const revoked = await lease("engineering");
  assert.deepEqual(revoked.grants.map((grant) => grant.id), ["image.add"]);
});
