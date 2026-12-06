import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { containerFromContribution, routeWorkflowEvent, type NodeTurnResult } from "@autopilot/contracts";
import type { NodeTurnRequest, PluginTool, ToolCallContext } from "@autopilot/plugin-api";
import { openMemoryDb } from "../../apps/plugin-host/src/db/testing";
import { deliverWorkflowEvent } from "../../apps/plugin-host/src/domain/workflow-dispatch";
import { memoryStorage, startBuiltinPlugins } from "../../apps/plugin-host/src/plugins/testing";
import { POST_MERGE_AGENT, SCANNER_AGENT } from "./ids";
import { onMerged } from "./post-merge";
import { itemId, recordDebtTurn } from "./record";
import { startScan } from "./scan";
import { listChecks, listItems, recallTurn } from "./store";
import { debtTools } from "./tools";

const manifest = JSON.parse(readFileSync(new URL("./plugin.json", import.meta.url), "utf8")) as { id: string; contributes: Record<string, unknown>[] };

const node = (id: string, agent: string, order: number, extra: Record<string, unknown> = {}) => ({
  id,
  title: id,
  plugin: agent.split("/")[0]!,
  agent,
  order,
  lead: false,
  ...extra,
});

const workflow = {
  version: 1 as const,
  name: "With debt",
  description: "",
  entry: "planning",
  nodes: [
    { ...node("planning", "autopilot.planning/pm", 0), lead: true },
    node("engineering", "autopilot.engineering/agent", 1),
    node("debt", POST_MERGE_AGENT, 2, { harness: { adapter: "scripted" } }),
    node("scanner", SCANNER_AGENT, 3, { harness: { adapter: "scripted" } }),
  ],
  links: [{ from: "engineering", to: "debt", trigger: "pr.merged" }],
};

async function project(withNodes = true) {
  const db = await openMemoryDb();
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Queue','queue',$1::jsonb)`, [
    JSON.stringify(withNodes ? { workflow } : {}),
  ]);
  await db.rows(`insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_api','proj_1','api','/tmp/api','https://example.com/acme/api.git')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1','proj_1','Add the queue','agent/queue')`);
  return db;
}

function queueing() {
  const requests: NodeTurnRequest[] = [];
  return {
    requests,
    turns: {
      async enqueue(request: NodeTurnRequest) {
        requests.push(request);
        return { id: `nturn_${requests.length}` };
      },
      handle() {},
    },
  };
}

const result = (turnId: string, output: unknown, status: NodeTurnResult["status"] = "completed", error: string | null = null): NodeTurnResult => ({
  turnId,
  projectId: "proj_1",
  agent: POST_MERGE_AGENT,
  workstreamId: "ws_1",
  status,
  summary: null,
  error,
  output,
});

test("the post-merge node subscribes to pr.merged, which engineering sends", () => {
  const containers = manifest.contributes.map((contribution) => containerFromContribution(manifest.id, contribution)!);
  assert.deepEqual(containers.map((container) => [container.id, container.capability, container.subscribes]), [
    [POST_MERGE_AGENT, "debt.post_merge", ["pr.merged"]],
    [SCANNER_AGENT, "debt.scan", ["debt.scan_requested"]],
  ]);
  const deliveries = routeWorkflowEvent(workflow, { type: "pr.merged", sourceNodeId: "engineering" }, containers);
  assert.deepEqual(deliveries.map((delivery) => delivery.to.id), ["debt"]);
});

test("after a merge the node reads the workstream transcript and queues the debt turn", async () => {
  const db = await project();
  try {
    for (const [type, text] of [["user.message", "Add a queue for webhooks"], ["agent.message", "I hard-coded the retry count and skipped the dead-letter queue for now."]]) {
      await db.rows(`insert into events (workstream_id, type, payload, chat_surface, chat_id) values ('ws_1',$1,$2::jsonb,'workstream','ws_1')`, [type, JSON.stringify({ text })]);
    }
    const storage = memoryStorage();
    const queue = queueing();
    const started = await onMerged(
      { db, storage, turns: queue.turns },
      { projectId: "proj_1", payload: { workstreamId: "ws_1", title: "Add the queue", number: 7 }, node: { harness: { adapter: "scripted" } }, log: () => {} },
    );
    assert.equal(started.queued, true);
    const request = queue.requests[0]!;
    assert.equal(request.agent, POST_MERGE_AGENT);
    assert.equal(request.workstreamId, "ws_1");
    assert.equal(request.adapter, "scripted");
    const text = (request.instructions ?? []).join("\n");
    assert.match(text, /hard-coded the retry count and skipped the dead-letter queue/);
    assert.match(text, /User: Add a queue for webhooks/);
    assert.match(text, /code changes could not be read/);
    assert.deepEqual(await recallTurn(storage, "proj_1", "nturn_1"), { kind: "merge", workstreamId: "ws_1", title: "Add the queue", number: 7, turnId: "nturn_1" });
  } finally {
    await db.close();
  }
});

test("a harness that cannot run is reported, not thrown, so the merge is never held up", async () => {
  const db = await project();
  try {
    const queue = queueing();
    const logs: string[] = [];
    const started = await onMerged(
      { db, storage: memoryStorage(), turns: queue.turns },
      { projectId: "proj_1", payload: { workstreamId: "ws_1" }, node: { harness: { adapter: "claude", model: "opus" } }, log: (message) => logs.push(message) },
    );
    assert.equal(started.queued, false);
    assert.equal(queue.requests.length, 0);
    assert.match(logs[0]!, /was not started/);
  } finally {
    await db.close();
  }
});

test("findings are recorded with description, location, why, priority and a link to their source", async () => {
  const storage = memoryStorage();
  const turn = { kind: "merge", turnId: "nturn_1", workstreamId: "ws_1", taskId: "pt_1", number: 7, url: "https://example.com/pr/7" } as const;
  await storage.put("pending", "proj_1:nturn_1", turn);
  const check = await recordDebtTurn(
    storage,
    result("nturn_1", {
      checked: true,
      summary: "Read the transcript and diff.",
      findings: [{ title: "Hard-coded retry count", description: "Retries are fixed at 3.", location: "src/queue.ts", whyItMatters: "Cannot tune under load.", priority: "high" }],
    }),
    "code_change",
    "2026-12-01T10:00:00.000Z",
  );
  assert.equal(check?.state, "checked");
  assert.equal(check?.found, 1);
  const [item] = await listItems(storage, "proj_1");
  assert.equal(item?.id, itemId("proj_1", "src/queue.ts", "Hard-coded retry count"));
  assert.equal(item?.origin, "code_change");
  assert.equal(item?.status, "open");
  assert.deepEqual(item?.source, turn);
  assert.equal(await recallTurn(storage, "proj_1", "nturn_1"), null, "the pending note is gone once recorded");
});

test("a check that finds nothing records that it checked", async () => {
  const storage = memoryStorage();
  await storage.put("pending", "proj_1:nturn_1", { kind: "scan", turnId: "nturn_1" });
  await recordDebtTurn(storage, result("nturn_1", { checked: true, summary: "Read all of src; nothing worth recording.", findings: [] }), "existing");
  assert.equal((await listItems(storage, "proj_1")).length, 0);
  const [check] = await listChecks(storage, "proj_1");
  assert.deepEqual([check?.state, check?.found, check?.summary], ["checked", 0, "Read all of src; nothing worth recording."]);
});

test("a failed or unreadable debt turn is a failed check, never an error", async () => {
  const storage = memoryStorage();
  await storage.put("pending", "proj_1:a", { kind: "merge", turnId: "a" });
  await storage.put("pending", "proj_1:b", { kind: "merge", turnId: "b" });
  assert.equal((await recordDebtTurn(storage, result("a", null, "failed", "The lease ran out."), "code_change"))?.summary, "The lease ran out.");
  assert.equal((await recordDebtTurn(storage, result("b", { nonsense: true }), "code_change"))?.state, "failed");
  assert.equal((await listItems(storage, "proj_1")).length, 0);
  assert.equal(await recordDebtTurn(storage, result("never-queued", {}), "code_change"), null);
});

test("a repeated finding is the same item and keeps its priority", async () => {
  const storage = memoryStorage();
  const finding = { title: "Duplicated parser", description: "Two parsers.", location: "src/a.ts", whyItMatters: "Drift.", priority: "low" };
  for (const id of ["t1", "t2"]) {
    await storage.put("pending", `proj_1:${id}`, { kind: "scan", turnId: id });
    await recordDebtTurn(storage, result(id, { checked: true, summary: "ok", findings: [{ ...finding, priority: id === "t1" ? "low" : "critical" }] }), "existing");
  }
  const items = await listItems(storage, "proj_1");
  assert.equal(items.length, 1);
  assert.equal(items[0]?.priority, "low");
});

test("a scan queues the scanner on the project's repositories, and says why when it cannot", async () => {
  const db = await project();
  try {
    const queue = queueing();
    const started = await startScan({ db, storage: memoryStorage(), turns: queue.turns }, { projectId: "proj_1", scope: "the queue module", node: { harness: { adapter: "scripted" } } });
    assert.equal(started.queued, true);
    assert.match(queue.requests[0]!.objective, /api: https:\/\/example.com\/acme\/api.git/);
    assert.match(queue.requests[0]!.objective, /Scope: the queue module/);
    assert.equal(queue.requests[0]!.workstreamId, undefined, "a scan runs outside any ticket");
    await db.rows(`delete from repos`);
    const none = await startScan({ db, storage: memoryStorage(), turns: queue.turns }, { projectId: "proj_1", node: null });
    assert.equal(none.queued, false);
  } finally {
    await db.close();
  }
});

async function seededItem(storage: ReturnType<typeof memoryStorage>) {
  await storage.put("pending", "proj_1:nturn_1", { kind: "scan", turnId: "nturn_1" });
  await recordDebtTurn(
    storage,
    result("nturn_1", { checked: true, summary: "ok", findings: [{ title: "Slow query", description: "N+1.", location: "src/db.ts", whyItMatters: "Latency.", priority: "medium" }] }),
    "existing",
  );
  return itemId("proj_1", "src/db.ts", "Slow query");
}

function toolsFor(db: Awaited<ReturnType<typeof project>>, storage: ReturnType<typeof memoryStorage>) {
  const tools = new Map(debtTools({ db, storage, turns: queueing().turns }).map((tool) => [tool.id, tool] as const));
  const call = (id: string, input: unknown, conversationId: string | null = "conv_1") =>
    tools.get(id)!.handler(input, { projectId: "proj_1", role: "pm", workstreamId: null, conversationId, storage, log() {} } satisfies ToolCallContext) as Promise<Record<string, any>>;
  return { tools, call };
}

test("the Project Lead cannot prioritise or solve an item until the user has answered", async () => {
  const db = await project();
  try {
    const storage = memoryStorage();
    const id = await seededItem(storage);
    const { call } = toolsFor(db, storage);
    await db.rows(`insert into planning_conversations (id, project_id, title) values ('conv_1','proj_1','PM')`);
    assert.equal((await call("act", { id, answer: "yes" })).ok, false, "no question was asked yet");
    assert.equal((await call("ask", { id, kind: "prioritise", question: "Make this high?", priority: "high" }, null)).ok === false, true, "a worker run cannot ask the user");
    assert.equal((await call("ask", { id, kind: "prioritise", question: "Make this high?", priority: "high" })).ok, true);

    const refused = await call("act", { id, answer: "yes" });
    assert.equal(refused.ok, false);
    assert.match(refused.error, /has not answered yet/);
    assert.equal((await listItems(storage, "proj_1"))[0]?.priority, "medium", "nothing changed without the answer");

    await db.rows(`insert into events (type, payload, chat_surface, chat_id) values ('user.message', '{"text":"yes, do it"}'::jsonb, 'planning', 'conv_1')`);
    const done = await call("act", { id, answer: "yes" });
    assert.equal(done.ok, true, JSON.stringify(done));
    assert.equal((await listItems(storage, "proj_1"))[0]?.priority, "high");
    assert.equal((await call("act", { id, answer: "yes" })).ok, false, "an answer is used once");
  } finally {
    await db.close();
  }
});

test("a no leaves the item as it was, and a yes to solving hands back a brief and starts nothing", async () => {
  const db = await project();
  try {
    const storage = memoryStorage();
    const id = await seededItem(storage);
    const { call } = toolsFor(db, storage);
    await db.rows(`insert into planning_conversations (id, project_id, title) values ('conv_1','proj_1','PM')`);
    await call("ask", { id, kind: "solve", question: "Should I start a workstream for it?" });
    await db.rows(`insert into events (type, payload, chat_surface, chat_id) values ('user.message', '{"text":"not now"}'::jsonb, 'planning', 'conv_1')`);
    assert.match((await call("act", { id, answer: "no" })).message, /declined/);
    assert.equal((await listItems(storage, "proj_1"))[0]?.status, "open");

    await call("ask", { id, kind: "solve", question: "How about now?" });
    await db.rows(`insert into events (type, payload, chat_surface, chat_id) values ('user.message', '{"text":"yes"}'::jsonb, 'planning', 'conv_1')`);
    const agreed = await call("act", { id, answer: "yes" });
    assert.equal(agreed.ok, true);
    assert.match(agreed.brief.title, /Slow query/);
    assert.match(agreed.brief.objective, /src\/db.ts/);
    assert.equal((await listItems(storage, "proj_1"))[0]?.status, "solving");
    const [row] = await db.rows<{ n: number }>(`select count(*)::int as n from workstreams where project_id = 'proj_1'`);
    assert.equal(row?.n, 1, "no workstream was started");
  } finally {
    await db.close();
  }
});

test("the tools are offered only to a project that added a debt node, and list reads the record", async () => {
  const db = await project(false);
  const withNodes = await project();
  try {
    const storage = memoryStorage();
    const id = await seededItem(storage);
    const available = async (database: typeof db) => {
      const { tools } = toolsFor(database, storage);
      const tool = tools.get("list") as PluginTool;
      return tool.available!({ projectId: "proj_1" });
    };
    assert.equal(await available(db), false);
    assert.equal(await available(withNodes), true);
    const { call } = toolsFor(withNodes, storage);
    const listed = await call("list", {});
    assert.equal(listed.items[0].id, id);
    assert.equal(listed.items[0].location, "src/db.ts");
    assert.equal(listed.checks[0].state, "checked");
  } finally {
    await db.close();
    await withNodes.close();
  }
});

test("pr.merged delivered through the project's workflow queues a debt turn on the merged workstream", async () => {
  const db = await project();
  try {
    await startBuiltinPlugins(db);
    const sent = await deliverWorkflowEvent(db, {
      projectId: "proj_1",
      type: "pr.merged",
      sourceNodeId: "engineering",
      payload: { workstreamId: "ws_1", title: "Add the queue", number: 7 },
    });
    assert.deepEqual(sent.deliveries.map((delivery) => delivery.agent), [POST_MERGE_AGENT]);
    const turns = await db.rows<{ agent: string; workstream_id: string; adapter: string }>(`select agent, workstream_id, adapter from node_turns`);
    assert.deepEqual(turns, [{ agent: POST_MERGE_AGENT, workstream_id: "ws_1", adapter: "scripted" }]);
  } finally {
    await db.close();
  }
});
