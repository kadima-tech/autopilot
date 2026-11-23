import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { parseReferenceIds, resolveReferences } from "./references";

test("ids are trimmed, deduplicated and kept in order", () => {
  assert.deepEqual(parseReferenceIds(" ws_a,run_b,,ws_a , pnote_c"), ["ws_a", "run_b", "pnote_c"]);
  assert.deepEqual(parseReferenceIds(""), []);
});

test("reference ids resolve to what they name, in the order asked", async () => {
  const db = await openMemoryDb();
  try {
    for (const statement of [
      `insert into projects (id, name, slug) values ('proj_ref', 'Refs', 'refs')`,
      `insert into workstreams (id, project_id, title, status, branch)
         values ('ws_40d8bfa532', 'proj_ref', 'Ids show as names', 'running', 'agent/refs')`,
      `insert into tasks (id, workstream_id, title) values ('task_ref', 'ws_40d8bfa532', 'Ids')`,
      `insert into runs (id, task_id, workstream_id, status, adapter, created_at)
         values ('run_00000000a1', 'task_ref', 'ws_40d8bfa532', 'succeeded', 'scripted', now() - interval '1 hour'),
                ('run_00000000b2', 'task_ref', 'ws_40d8bfa532', 'running', 'scripted', now())`,
      `insert into planning_conversations (id, project_id, title) values ('conv_ref', 'proj_ref', 'PM')`,
      `insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason, status)
         values ('paction_e6b7833df3', 'conv_ref', 'turn_1', 'k1',
                 '{"kind":"create_task","title":"Ship login"}', 'asked', 'applied')`,
      `insert into project_notes (id, project_id, title) values ('pnote_3580a4c83a', 'proj_ref', 'Rough idea')`,
    ]) {
      await db.rows(statement);
    }

    const references = await resolveReferences(
      db,
      parseReferenceIds(
        "pnote_3580a4c83a,run_00000000b2,ws_40d8bfa532,ws_ffffffffff,paction_e6b7833df3,run_00000000a1,ptask_x",
      ),
    );
    assert.deepEqual(
      references.map((reference) => reference.id),
      ["pnote_3580a4c83a", "run_00000000b2", "ws_40d8bfa532", "paction_e6b7833df3", "run_00000000a1"],
      "unknown ids and tasks are left out",
    );
    const byId = (id: string) => references.find((reference) => reference.id === id);
    assert.deepEqual(byId("pnote_3580a4c83a"), {
      id: "pnote_3580a4c83a",
      kind: "note",
      projectId: "proj_ref",
      title: "Rough idea",
      status: "raw",
    });
    assert.deepEqual(byId("ws_40d8bfa532"), {
      id: "ws_40d8bfa532",
      kind: "workstream",
      projectId: "proj_ref",
      title: "Ids show as names",
      status: "running",
    });
    assert.deepEqual(byId("run_00000000b2"), {
      id: "run_00000000b2",
      kind: "run",
      projectId: "proj_ref",
      title: "Ids show as names",
      status: "running",
      workstreamId: "ws_40d8bfa532",
      number: 2,
    });
    assert.equal(byId("run_00000000a1")?.number, 1);
    assert.deepEqual(byId("paction_e6b7833df3"), {
      id: "paction_e6b7833df3",
      kind: "action",
      projectId: "proj_ref",
      title: "",
      status: "applied",
      conversationId: "conv_ref",
      action: { kind: "create_task", title: "Ship login" },
    });
    assert.deepEqual(await resolveReferences(db, []), []);
  } finally {
    await db.close();
  }
});
