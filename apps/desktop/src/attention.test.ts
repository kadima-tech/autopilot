import assert from "node:assert/strict";
import test from "node:test";
import {
  badgeText,
  collectAttentions,
  diffAttention,
  notificationFor,
  windowTitle,
  type AttentionRecord,
  type SnapshotLike,
} from "./attention";

function snapshot(overrides: Partial<SnapshotLike> = {}): SnapshotLike {
  return {
    workstreams: [
      {
        id: "ws_1",
        title: "Notes API",
        attentions: [
          {
            id: "att_approval",
            workstreamId: "ws_1",
            dedupeKey: "approval:ap_1",
            kind: "approval",
            severity: "normal",
            title: "Approve execution",
            detail: "High risk change",
            action: "approve",
            createdAt: "2026-01-01T00:00:00.000Z",
          },
        ],
      },
    ],
    ...overrides,
  };
}

test("collects attention across workstreams and sorts urgent first", () => {
  const items = collectAttentions({
    workstreams: [
      {
        id: "ws_1",
        title: "First",
        attentions: [
          {
            id: "a",
            workstreamId: "ws_1",
            dedupeKey: "normal",
            kind: "failure",
            severity: "normal",
            title: "Normal",
            detail: "",
            action: "retry",
          },
        ],
      },
      {
        id: "ws_2",
        title: "Second",
        attentions: [
          {
            id: "b",
            workstreamId: "ws_2",
            dedupeKey: "urgent",
            kind: "approval",
            severity: "urgent",
            title: "Urgent",
            detail: "",
            action: "approve",
          },
        ],
      },
    ],
  });

  assert.equal(items.length, 2);
  assert.equal(items[0]?.title, "Urgent");
  assert.equal(items[0]?.workstreamTitle, "Second");
  assert.equal(items[0]?.key, "ws_2:urgent");
});

test("the first successful snapshot establishes a baseline without notifications", () => {
  const current = collectAttentions(snapshot());
  const change = diffAttention(null, current);

  assert.equal(change.initialized, false);
  assert.deepEqual(change.added, []);
  assert.deepEqual(change.removed, []);
  assert.deepEqual(change.active, current);
});

test("only genuinely new attention is added", () => {
  const previous = collectAttentions(snapshot());
  const current = collectAttentions(
    snapshot({
      workstreams: [
        {
          ...snapshot().workstreams[0]!,
          attentions: [
            ...snapshot().workstreams[0]!.attentions,
            {
              id: "att_failure",
              workstreamId: "ws_1",
              dedupeKey: "run-failed:run_1",
              kind: "failure",
              severity: "urgent",
              title: "Run failed",
              detail: "node --test failed",
              action: "retry",
              createdAt: "2026-01-01T00:01:00.000Z",
            },
          ],
        },
      ],
    }),
  );

  const change = diffAttention(previous, current);
  assert.equal(change.initialized, true);
  assert.deepEqual(
    change.added.map((item) => item.key),
    ["ws_1:run-failed:run_1"],
  );
  assert.deepEqual(change.removed, []);
});

test("resolved attention is removed and can notify again if it reappears", () => {
  const baseline = collectAttentions(snapshot());
  const resolved = diffAttention(baseline, []);
  assert.deepEqual(
    resolved.removed.map((item) => item.key),
    ["ws_1:approval:ap_1"],
  );

  const reappeared = diffAttention([], baseline);
  assert.deepEqual(
    reappeared.added.map((item) => item.key),
    ["ws_1:approval:ap_1"],
  );
});

test("a duplicate attention row is collapsed", () => {
  const item = snapshot().workstreams[0]!.attentions[0]!;
  const items = collectAttentions({
    workstreams: [
      { id: "ws_1", title: "Notes API", attentions: [item, { ...item }] },
    ],
  });
  assert.equal(items.length, 1);
});

test("notification copy names one item and summarises many", () => {
  const [one] = collectAttentions(snapshot());
  const single = notificationFor([one!]);
  assert.equal(single?.title, "Approve execution");
  assert.equal(single?.subtitle, "Notes API");
  assert.match(single?.body ?? "", /High risk/);

  const current = collectAttentions({
    workstreams: [
      {
        id: "ws_1",
        title: "Notes API",
        attentions: [
          ...snapshot().workstreams[0]!.attentions,
          {
            id: "att_failure",
            workstreamId: "ws_1",
            dedupeKey: "run-failed:run_1",
            kind: "failure",
            severity: "urgent",
            title: "Run failed",
            detail: "tests failed",
            action: "retry",
          },
        ],
      },
    ],
  });
  const many = notificationFor(current);
  assert.equal(many?.title, "2 items need attention");
  assert.equal(many?.urgency, "critical");
  assert.match(many?.body ?? "", /Notes API/);
});

test("no notification copy for an empty change", () => {
  assert.equal(notificationFor([]), null);
});

test("window title and badge text are readable and bounded", () => {
  assert.equal(windowTitle(0), "Autopilot");
  assert.equal(windowTitle(1), "Autopilot — 1 needs attention");
  assert.equal(windowTitle(3), "Autopilot — 3 need attention");
  assert.equal(badgeText(0), "");
  assert.equal(badgeText(7), "7");
  assert.equal(badgeText(140), "99+");
});

test("malformed snapshot rows do not throw", () => {
  const items: AttentionRecord[] = collectAttentions({
    workstreams: [
      {
        id: "ws_1",
        title: "Notes",
        attentions: [
          {
            id: "",
            workstreamId: "ws_1",
            dedupeKey: "only-key",
            kind: "failure",
            severity: "normal",
            title: "",
            detail: "",
            action: "inspect",
          },
        ],
      },
      null as never,
    ],
  });
  assert.equal(items.length, 1);
  assert.equal(items[0]?.title, "Needs attention");
});
