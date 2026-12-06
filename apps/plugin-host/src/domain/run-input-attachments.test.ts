import assert from "node:assert/strict";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { MAX_ATTACHMENT_TOTAL_BYTES } from "@autopilot/contracts";
import { configureAttachmentStore, insertAttachments, runInputAttachmentIds } from "./attachments";
import { openMemoryDb } from "../db/testing";

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

async function fixture(t: test.TestContext) {
  configureAttachmentStore(await mkdtemp(path.join(tmpdir(), "autopilot-run-inputs-")));
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug) values ('p1','One','one');
    insert into workstreams (id, project_id, title, objective, status, branch, base_branch)
      values ('ws_1','p1','Fix merge','Fix merge','running','agent/fix','main'),
             ('ws_2','p1','Other','Other','running','agent/other','main');
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval, created_at)
      values ('task_start','ws_1','Fix merge','Bug report','low','completed',false, now() - interval '3 hours'),
             ('task_follow','ws_1','Continue','Try again','low','completed',false, now() - interval '2 hours'),
             ('task_later','ws_1','Later','Later','low','queued',false, now() - interval '1 hour'),
             ('task_other','ws_2','Other','Other','low','completed',false, now() - interval '4 hours');
    insert into runs (id, task_id, workstream_id, attempt, status, adapter)
      values ('run_start','task_start','ws_1',1,'completed','scripted');
  `);
  const attach = async (id: string, scope: { workstreamId: string; taskId?: string; runId?: string }, size?: number) => {
    await insertAttachments(db, [{ id, name: `${id}.png`, mimeType: "image/png", size: 0, data: PNG }], scope);
    if (size !== undefined) await db.rows(`update attachments set size = $2 where id = $1`, [id, size]);
  };
  return { db, attach };
}

test("a follow-up run keeps the images the work started from, ahead of its own", async (t) => {
  const { db, attach } = await fixture(t);
  await attach("att_bug_screenshot", { workstreamId: "ws_1", taskId: "task_start" });
  await attach("att_follow_up", { workstreamId: "ws_1", taskId: "task_follow" });
  // What the agent published, a later message's image and another workstream's are not input.
  await attach("att_agent_output", { workstreamId: "ws_1", runId: "run_start" });
  await attach("att_later", { workstreamId: "ws_1", taskId: "task_later" });
  await attach("att_elsewhere", { workstreamId: "ws_2", taskId: "task_other" });

  assert.deepEqual(await runInputAttachmentIds(db, "task_follow"), ["att_bug_screenshot", "att_follow_up"]);
  assert.deepEqual(await runInputAttachmentIds(db, "task_start"), ["att_bug_screenshot"]);
});

test("earlier images stay within the size budget; the run's own are always sent", async (t) => {
  const { db, attach } = await fixture(t);
  // Sizes come from the stored metadata, so a large `size` stands in for a large image.
  await attach("att_first", { workstreamId: "ws_1", taskId: "task_start" }, MAX_ATTACHMENT_TOTAL_BYTES - 100);
  await attach("att_too_much", { workstreamId: "ws_1", taskId: "task_start" }, 200);
  await attach("att_small", { workstreamId: "ws_1", taskId: "task_follow" }, 50);
  await attach("att_own", { workstreamId: "ws_1", taskId: "task_later" }, MAX_ATTACHMENT_TOTAL_BYTES);

  assert.deepEqual(await runInputAttachmentIds(db, "task_later"), ["att_first", "att_small", "att_own"]);
});
