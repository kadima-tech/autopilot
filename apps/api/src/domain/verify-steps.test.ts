import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import Fastify from "fastify";
import { openMemoryDb } from "../db/testing";
import { registerVerifyRoutes } from "../verify-routes";
import { projectPlaybook } from "./project-playbook";
import { StepRunManager } from "./step-runs";
import { VerifyActivity } from "./checkout-provisioning";
import { stepEvidence, verifySteps, workerCommands } from "./verify-steps";

test("a step the worker did not run is unverified, and one it ran shows its real exit", () => {
  const playbook = projectPlaybook({ playbook: { run: "pnpm dev", build: "pnpm build", test: "pnpm test" } });
  const worker = workerCommands([
    { payload: { name: "Bash", args: { command: "cd app && pnpm  test" }, ok: true, exitCode: 0, phase: "completed" } },
    { payload: { name: "Bash", args: { command: "pnpm build" }, ok: false, exitCode: 2, phase: "completed" } },
    { payload: { name: "Bash", args: { command: "pnpm dev" }, phase: "started" } },
  ]);
  const steps = verifySteps(playbook, worker);
  const by = Object.fromEntries(steps.map((s) => [s.id, s]));
  assert.deepEqual(steps.map((s) => s.group), ["Run", "Build", "Test"]);
  assert.equal(by.test.evidence.state, "passed");
  assert.equal(by.build.evidence.state, "failed");
  assert.match(by.build.evidence.detail, /exit 2/);
  assert.equal(by.run.evidence.state, "unverified");
  assert.match(by.run.confirm ?? "", /keeps running/);
  assert.match(by.build.confirm ?? "", /several minutes/);
  assert.equal(by.test.confirm, null);
  assert.equal(stepEvidence("x", []).state, "unverified");
});

test("a destructive command asks before it runs", () => {
  const steps = verifySteps(projectPlaybook({ playbook: { build: "pnpm run build:clean" } }), []);
  assert.match(steps[0]?.confirm ?? "", /delete files/);
});

test("steps are run on this machine, show live output, stop, and report the real exit", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-steps-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const checkout = path.join(dir, "worktrees", "ws1", "home");
  await mkdir(checkout, { recursive: true });
  const db = await openMemoryDb();
  t.after(() => db.close());
  const script = `process.stdout.write(String(7));process.exit(3)`;
  await db.exec(`
    insert into projects (id, name, slug, configuration)
      values ('p1','P','p','{"playbook":{"test":"node -e \\"${script}\\"","run":"node -e \\"setInterval(()=>{},1000)\\""}}');
    insert into workstreams (id, project_id, title, branch) values ('ws1','p1','W','agent/w');
  `);
  const stepRuns = new StepRunManager();
  t.after(() => stepRuns.closeAll());
  const app = Fastify();
  t.after(() => app.close());
  registerVerifyRoutes(app, { db, repos: { homePath: (id: string) => path.join(dir, "worktrees", id, "home") } as any, stepRuns, verifyActivity: new VerifyActivity() });

  const listed = (await app.inject({ method: "GET", url: "/api/workstreams/ws1/verify-steps" })).json();
  assert.deepEqual(listed.steps.map((s: any) => s.id), ["run", "test"]);
  assert.equal(listed.unavailable, null);
  assert.equal((await app.inject({ method: "POST", url: "/api/workstreams/ws1/verify-steps/nope/run" })).statusCode, 400);

  const wait = async (id: string, done: (status: string) => boolean) => {
    for (let i = 0; i < 100; i += 1) {
      const read = (await app.inject({ method: "GET", url: `/api/step-runs/${id}` })).json();
      if (done(read.run.status)) return read;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    throw new Error("step did not settle");
  };

  const failing = (await app.inject({ method: "POST", url: "/api/workstreams/ws1/verify-steps/test/run" })).json().run;
  const finished = await wait(failing.id, (s) => s !== "running");
  assert.equal(finished.run.status, "failed");
  assert.equal(finished.run.exitCode, 3);
  assert.match(finished.output, /7/);
  const tail = (await app.inject({ method: "GET", url: `/api/step-runs/${failing.id}?after=${finished.next}` })).json();
  assert.equal(tail.output, "");

  const service = (await app.inject({ method: "POST", url: "/api/workstreams/ws1/verify-steps/run/run" })).json().run;
  assert.equal(service.status, "running");
  await app.inject({ method: "DELETE", url: `/api/step-runs/${service.id}` });
  const stopped = await wait(service.id, (s) => s === "stopped");
  assert.match(stopped.output, /Stopped by you/);
});

test("a missing checkout refuses to run and says so", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug, configuration) values ('p1','P','p','{"playbook":{"test":"pnpm test"}}');
    insert into workstreams (id, project_id, title, branch) values ('ws1','p1','W','agent/w');
  `);
  const app = Fastify();
  t.after(() => app.close());
  registerVerifyRoutes(app, { db, repos: { homePath: () => "/nonexistent/checkout" } as any, stepRuns: new StepRunManager(), verifyActivity: new VerifyActivity() });
  const run = await app.inject({ method: "POST", url: "/api/workstreams/ws1/verify-steps/test/run" });
  assert.equal(run.statusCode, 400);
  assert.match(run.json().error, /could not be located/);
});
