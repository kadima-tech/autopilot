import assert from "node:assert/strict";
import test from "node:test";
import type { AttentionChange, SnapshotLike } from "./attention";
import { AttentionMonitor } from "./monitor";

function snapshot(extra = false): SnapshotLike {
  return {
    workstreams: [
      {
        id: "ws_1",
        title: "Notes API",
        attentions: [
          {
            id: "att_1",
            workstreamId: "ws_1",
            dedupeKey: "approval:ap_1",
            kind: "approval",
            severity: "normal",
            title: "Approve execution",
            detail: "High risk",
            action: "approve",
            createdAt: "2026-01-01T00:00:00.000Z",
          },
          ...(extra
            ? [
                {
                  id: "att_2",
                  workstreamId: "ws_1",
                  dedupeKey: "run-failed:run_1",
                  kind: "failure" as const,
                  severity: "urgent" as const,
                  title: "Run failed",
                  detail: "tests failed",
                  action: "retry",
                  createdAt: "2026-01-01T00:01:00.000Z",
                },
              ]
            : []),
        ],
      },
    ],
  };
}

function response(body: unknown): Response {
  return { ok: true, json: async () => body } as unknown as Response;
}

test("the first poll establishes a baseline and later polls report only additions", async () => {
  const changes: AttentionChange[] = [];
  let extra = false;
  const monitor = new AttentionMonitor({
    baseUrl: "http://local",
    onState: (change) => changes.push(change),
    fetchImpl: (async () => response(snapshot(extra))) as typeof fetch,
  });

  await monitor.poll();
  assert.equal(changes.length, 1);
  assert.equal(changes[0]?.initialized, false);
  assert.deepEqual(changes[0]?.added, []);

  extra = true;
  await monitor.poll();
  assert.equal(changes.length, 2);
  assert.equal(changes[1]?.initialized, true);
  assert.deepEqual(
    changes[1]?.added.map((item) => item.key),
    ["ws_1:run-failed:run_1"],
  );
});

test("a failed poll keeps the previous attention set instead of clearing it", async () => {
  let fail = false;
  const changes: AttentionChange[] = [];
  const errors: string[] = [];
  const monitor = new AttentionMonitor({
    baseUrl: "http://local",
    onState: (change) => changes.push(change),
    onError: (error) => errors.push(error.message),
    fetchImpl: (async () => {
      if (fail) throw new Error("offline");
      return response(snapshot());
    }) as typeof fetch,
  });

  await monitor.poll();
  fail = true;
  await monitor.poll();
  assert.equal(errors.length, 1);
  assert.equal(changes.length, 1);

  // The same item coming back after the outage is not a new interruption.
  fail = false;
  await monitor.poll();
  assert.equal(changes.length, 2);
  assert.deepEqual(changes[1]?.added, []);
});

test("a lower-level failure is reported once, not once per poll", async () => {
  const errors: string[] = [];
  const monitor = new AttentionMonitor({
    baseUrl: "http://local",
    onState: () => undefined,
    onError: (error) => errors.push(error.message),
    fetchImpl: (async () => {
      throw new Error("connection refused");
    }) as typeof fetch,
  });

  await monitor.poll();
  await monitor.poll();
  assert.deepEqual(errors, ["connection refused"]);
});
