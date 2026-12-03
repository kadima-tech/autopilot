import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { configureAttachmentStore } from "./attachments";
import { CommandService } from "./commands";
import { availableVerifyActions, projectPlaybook, verifyCommand } from "./project-playbook";
import { CheckoutLeases } from "./checkout-provisioning";
import { EventStore } from "./store";
import { openMemoryDb } from "../db/testing";

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAYAAACp8Z5+AAAAG0lEQVR4nGP49evXfxGNqP8wmgGZA6IZCKoAAM6nLBHwI9C+AAAAAElFTkSuQmCC";

test("the playbook says which operations a reviewer can run", () => {
  const playbook = projectPlaybook({ playbook: { test: "pnpm test", capture: "shot {out}" } });
  assert.deepEqual(availableVerifyActions(playbook), ["test", "capture"]);
  assert.deepEqual(verifyCommand(playbook, "test"), { ok: true, command: "pnpm test" });
  const missing = verifyCommand(playbook, "fake");
  assert.equal(missing.ok, false);
  if (!missing.ok) assert.match(missing.error, /runFake/);
});

test("workstream.verify runs the playbook command on the runtime and keeps a screenshot on the run", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-verify-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  configureAttachmentStore(dir);
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug, configuration)
      values ('p1','P','p','{"playbook":{"test":"pnpm test","capture":"shot {out} {route}"}}');
    insert into workstreams (id, project_id, title, branch) values ('ws1','p1','W','agent/w');
    insert into tasks (id, workstream_id, title) values ('t1','ws1','T');
    insert into runs (id, task_id, workstream_id, adapter, runtime_id) values ('r1','t1','ws1','claude','rt_a');
  `);
  const asked: any[] = [];
  const commands = new CommandService(db, new EventStore(db), { homePath: (id: string) => `/data/${id}/home` } as any, {} as any);
  commands.attachHub({
    cancelRun() {},
    installSandbox: async () => ({ ok: true, detail: "" }),
    refreshModels: async () => ({ ok: true, detail: "" }),
    installHarness: async () => ({ ok: true, detail: "" }),
    pushVault: async () => {},
    releaseWorkspaces: () => undefined,
    wake: () => undefined,
    checkoutLeases: new CheckoutLeases(db),
    verifyRuntimes: async () => [
      { runtimeId: "rt_a", name: "Studio", transport: "shared", forgeWorkspace: false, checkoutOnDemand: true, publicKey: null },
    ],
    execInWorkspace: async (input: { action: string }) => {
      asked.push(input);
      return input.action === "capture"
        ? { ok: true, detail: "Finished successfully.", output: "", screenshot: { name: "design.png", mimeType: "image/png", data: PNG } }
        : { ok: false, detail: "Exited with status 1.", output: "1 failing" };
    },
  } as any);

  const tests = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  assert.equal(tests.ok, false);
  assert.match(String((tests as any).error), /status 1[\s\S]*1 failing/);
  assert.equal(asked[0].command, "pnpm test");
  assert.equal(asked[0].runtimeId, "rt_a");
  assert.equal(asked[0].workspace, "/data/ws1/home");
  assert.equal((tests as any).result.state, "existing");
  assert.equal((tests as any).result.runtimeName, "Studio");

  const shot = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "capture", route: "design" } } as any);
  assert.equal(shot.ok, true, JSON.stringify(shot));
  assert.match(String((shot as any).result.imageUrl), /^\/api\/attachments\//);
  assert.equal((shot as any).result.runtimeName, "Studio");
  const events = await db.rows<Record<string, any>>(`select type from events where run_id = 'r1' and type = 'agent.image'`);
  assert.equal(events.length, 1);

  const none = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "fake" } } as any);
  assert.equal(none.ok, false);
  assert.match(String((none as any).error), /playbook/);
});
