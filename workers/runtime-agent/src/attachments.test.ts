import assert from "node:assert/strict";
import test from "node:test";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { prepareAttachments } from "./attachments";

test("lease images are written into the turn's workspace and named in its prompt", async (t) => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-attachments-"));
  t.after(() => rm(dir, { recursive: true, force: true }));

  const prepared = await prepareAttachments(dir, [
    { id: "att_1", name: "Checkout shot.png", mimeType: "image/png", size: 3, data: Buffer.from("png").toString("base64") },
  ]);

  assert.equal(prepared.files.length, 1);
  assert.equal(prepared.files[0]!.id, "att_1");
  assert.ok(prepared.files[0]!.path.startsWith(path.join(dir, ".autopilot", "attachments")));
  assert.equal((await readFile(prepared.files[0]!.path, "utf8")), "png");
  assert.match(prepared.objective, /## Attached images/);
  assert.ok(prepared.objective.includes(prepared.files[0]!.path), "the harness is told the absolute path to open");
});
