import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import {
  attachmentBlobPath,
  backfillAttachmentBlobs,
  configureAttachmentStore,
  insertAttachments,
  prepareAttachments,
  readAttachment,
} from "./attachments";
import { openMemoryDb } from "../db/testing";

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

/**
 * Attachments used to be base64 in Postgres. A planner full of screenshots then
 * bloated the embedded database until it aborted, so the bytes now live in a
 * content-addressed store and the table keeps only metadata.
 */
test("an attachment is stored as a file, not a database column", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-attach-"));
  configureAttachmentStore(dir);
  const db = await openMemoryDb();
  await db.exec(`
    insert into projects (id, name, slug) values ('p1','P','p');
    insert into workstreams (id, project_id, title, branch) values ('ws1','p1','W','agent/w');
  `);

  const [prepared] = prepareAttachments([{ name: "shot.png", mimeType: "image/png", data: PNG }]);
  await insertAttachments(db, [prepared!], { workstreamId: "ws1" });

  const row = (await db.one<Record<string, any>>(`select * from attachments where id = $1`, [prepared!.id]))!;
  assert.equal(row.storage, "file");
  assert.equal(row.data, null, "no base64 is kept in the database");
  assert.match(String(row.sha256), /^[0-9a-f]{64}$/);

  const onDisk = await readFile(attachmentBlobPath(String(row.sha256)));
  assert.deepEqual(onDisk, Buffer.from(PNG, "base64"));
  assert.equal(Number(row.size), onDisk.length);

  const stored = await readAttachment(db, prepared!.id);
  assert.deepEqual(stored?.bytes, Buffer.from(PNG, "base64"), "reading goes back through the store");
  assert.equal(stored?.mimeType, "image/png");

  await rm(dir, { recursive: true, force: true });
});

test("identical images share one file", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-attach-"));
  configureAttachmentStore(dir);
  const db = await openMemoryDb();
  await db.exec(`
    insert into projects (id, name, slug) values ('p1','P','p');
    insert into workstreams (id, project_id, title, branch) values ('ws1','p1','W','agent/w');
  `);

  const prepared = prepareAttachments([
    { name: "a.png", mimeType: "image/png", data: PNG },
    { name: "b.png", mimeType: "image/png", data: PNG },
  ]);
  await insertAttachments(db, prepared, { workstreamId: "ws1" });

  const rows = await db.rows<Record<string, any>>(`select sha256 from attachments`);
  assert.equal(new Set(rows.map((row) => row.sha256)).size, 1, "content addressing dedupes");

  await rm(dir, { recursive: true, force: true });
});

test("legacy base64 rows are backfilled and keep serving", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-attach-"));
  configureAttachmentStore(dir);
  const db = await openMemoryDb();
  await db.exec(`
    insert into projects (id, name, slug) values ('p1','P','p');
    insert into workstreams (id, project_id, title, branch) values ('ws1','p1','W','agent/w');
  `);
  // A row as an older install stored it.
  await db.exec(
    `insert into attachments (id, workstream_id, name, mime_type, size, data)
     values ('att_legacy','ws1','old.png','image/png',70,'${PNG}')`,
  );

  const before = await readAttachment(db, "att_legacy");
  assert.deepEqual(before?.bytes, Buffer.from(PNG, "base64"), "legacy rows are readable before the move");

  const moved = await backfillAttachmentBlobs(db);
  assert.equal(moved, 1);

  const row = (await db.one<Record<string, any>>(`select storage, sha256, data from attachments where id = 'att_legacy'`))!;
  assert.equal(row.storage, "file");
  assert.equal(row.data, null);
  const after = await readAttachment(db, "att_legacy");
  assert.deepEqual(after?.bytes, Buffer.from(PNG, "base64"), "the same id still serves the same bytes");

  await rm(dir, { recursive: true, force: true });
});
