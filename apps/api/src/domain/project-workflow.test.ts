import assert from "node:assert/strict";
import test from "node:test";
import Fastify from "fastify";
import { openMemoryDb } from "../db/testing";
import { registerRoutes } from "../routes";
import { EventStore, type StreamMessage } from "./store";

function node(id: string, order: number, lead: boolean) {
  return { id, title: id, plugin: `autopilot.${id}`, view: `autopilot.${id}/view`, order, lead };
}

function workflow(name: string, nodes: unknown[]) {
  return { workflow: { version: 1, name, nodes } };
}

const views = (answer: any): string[] => answer.workflow.nodes.map((n: { view: string }) => n.view);

/**
 * The control plane in the cluster runs this API alone, so the Workflow
 * screen's `GET`/`PUT /api/projects/:id/workflow` must answer here too, as the
 * Rust server does (`apps/server/tests/project_workflow.rs`).
 */
test("a project reads and saves its own workflow through the TypeScript API", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(
    `insert into projects (id, name, slug, configuration) values
       ('proj_wf_a', 'A', 'wf-a', '{"other": 1}'::jsonb), ('proj_wf_b', 'B', 'wf-b', '{}'::jsonb)`,
  );
  const store = new EventStore(db);
  const hints: StreamMessage[] = [];
  store.bus.on("message", (message: StreamMessage) => hints.push(message));
  const app = Fastify({ logger: false });
  t.after(() => app.close());
  const stub = {} as any;
  registerRoutes(app, {
    db,
    store,
    commands: stub,
    repos: stub,
    updates: stub,
    changes: stub,
    terminals: stub,
    noteCaptures: stub,
    hub: stub,
  });
  const call = async (method: "GET" | "PUT", url: string, body?: unknown) => {
    const response = await app.inject({ method, url, ...(body === undefined ? {} : { payload: body as object }) });
    return { status: response.statusCode, answer: response.json() };
  };
  const [a, b] = ["/api/projects/proj_wf_a/workflow", "/api/projects/proj_wf_b/workflow"];

  // Never saved: the default, Planning leading Engineering, Design, Canvas.
  let { status, answer } = await call("GET", a);
  assert.equal(status, 200, JSON.stringify(answer));
  assert.equal(answer.source, "default");
  assert.deepEqual(views(answer), [
    "autopilot.planning/view",
    "autopilot.engineering/view",
    "autopilot.design/view",
    "autopilot.canvas/view",
  ]);
  assert.equal(answer.workflow.entry, "planning");

  // Refusals carry the reason, as the Rust server words it.
  ({ status, answer } = await call("PUT", a, workflow("x", [node("planning", 0, false)])));
  assert.equal(status, 400);
  assert.equal(answer.error, "A workflow with nodes needs an entry point, the Project Lead.");
  assert.equal(answer.ok, false);
  assert.deepEqual(answer.issues[0], {
    code: "custom",
    path: ["entry"],
    message: "A workflow with nodes needs an entry point, the Project Lead.",
  });
  ({ status, answer } = await call("PUT", a, workflow("x", [node("planning", 0, true), node("design", 1, true)])));
  assert.equal(status, 400);
  assert.equal(
    answer.error,
    "A workflow can mark at most one Project Lead; 2 nodes are marked as the lead (planning, design).",
  );
  ({ status, answer } = await call("PUT", a, {}));
  assert.deepEqual({ status, answer }, { status: 400, answer: { ok: false, error: "Give the workflow to save as { workflow }." } });
  ({ status, answer } = await call("GET", "/api/projects/nope/workflow"));
  assert.deepEqual({ status, answer }, { status: 404, answer: { ok: false, error: "Unknown project." } });
  ({ status } = await call("PUT", "/api/projects/nope/workflow", workflow("x", [])));
  assert.equal(status, 404);
  ({ answer } = await call("GET", a));
  assert.equal(answer.source, "default", "a refused save stores nothing");
  assert.deepEqual(hints, [], "a refused save announces nothing");

  // Two projects, two workflows; the rest of the configuration is kept.
  ({ status, answer } = await call("PUT", a, workflow("Lean", [node("planning", 0, true), node("engineering", 1, false)])));
  assert.deepEqual([status, answer.source, answer.ok], [200, "saved", true], JSON.stringify(answer));
  assert.equal(answer.workflow.description, "", "the answer is the parsed document");
  assert.deepEqual(hints, [{ kind: "projects" }]);
  await call("PUT", b, workflow("Design led", [node("design", 0, false), node("planning", 5, true)]));
  const readA = (await call("GET", a)).answer;
  const readB = (await call("GET", b)).answer;
  assert.equal(readA.workflow.name, "Lean");
  assert.deepEqual(views(readA), ["autopilot.planning/view", "autopilot.engineering/view"]);
  assert.deepEqual([readB.workflow.name, readB.source], ["Design led", "saved"]);
  const other = await db.one<{ other: unknown }>(`select configuration -> 'other' as other from projects where id = 'proj_wf_a'`);
  assert.equal(other?.other, 1, "the rest of the configuration is saved");
});
