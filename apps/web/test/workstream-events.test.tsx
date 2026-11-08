import assert from "node:assert/strict";
import test from "node:test";
import type { Snapshot, StoredEvent } from "@autopilot/contracts";
import {
  prependOlderEvents,
  WORKSTREAM_EVENT_PAGE_SIZE,
  workstreamEventsUrl,
} from "../src/lib/workstreamEvents";
import { Store } from "../src/lib/store";

function event(seq: number, workstreamId = "ws_a"): StoredEvent {
  return {
    seq,
    workstreamId,
    runId: null,
    type: "run.progress",
    payload: {},
    actorId: "worker",
    createdAt: new Date(1_700_000_000_000 + seq * 1000).toISOString(),
  };
}

test("the workstream event URL asks for a bounded newest page", () => {
  assert.equal(
    workstreamEventsUrl("ws_a"),
    `/api/workstreams/ws_a/events?limit=${WORKSTREAM_EVENT_PAGE_SIZE}`,
  );
  assert.equal(
    workstreamEventsUrl("ws a", { before: 42, limit: 100 }),
    "/api/workstreams/ws%20a/events?limit=100&before=42",
  );
});

test("an older page is prepended once and stays in seq order", () => {
  const current = [event(10), event(11)];
  const older = [event(8), event(9), event(10)];

  assert.deepEqual(
    prependOlderEvents(current, older).map((item) => item.seq),
    [8, 9, 10, 11],
  );
});

test("a newer live copy wins over the same event in an older page", () => {
  const current = [{ ...event(9), payload: { message: "fresh" } }];
  const older = [{ ...event(9), payload: { message: "stale" } }];

  const [only] = prependOlderEvents(current, older);
  assert.deepEqual(only?.payload, { message: "fresh" });
});

test("prepending nothing keeps the existing array", () => {
  const current = [event(1)];
  assert.equal(prependOlderEvents(current, []), current);
});

class FakeEventSource {
  static instances: FakeEventSource[] = [];
  readonly url: string;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((message: { data: string }) => void) | null = null;
  closed = false;

  constructor(url: string) {
    this.url = url;
    FakeEventSource.instances.push(this);
  }

  close() {
    this.closed = true;
  }
}

function snapshot(cursor: number): Snapshot {
  return { cursor, projects: [], workstreams: [], runtimes: [], now: new Date().toISOString() };
}

test("a cold start opens the stream at the snapshot cursor, not seq 0", async () => {
  const realFetch = globalThis.fetch;
  const realEventSource = globalThis.EventSource;
  const calls: string[] = [];
  FakeEventSource.instances = [];

  globalThis.fetch = (async (input: string | URL | Request) => {
    calls.push(String(input));
    return { ok: true, json: async () => snapshot(42) } as Response;
  }) as typeof fetch;
  (globalThis as any).EventSource = FakeEventSource;

  try {
    const store = new Store();
    await store.connect();

    assert.deepEqual(calls, ["/api/snapshot"]);
    assert.equal(FakeEventSource.instances.length, 1);
    assert.equal(FakeEventSource.instances[0]!.url, "/api/stream?cursor=42");
    assert.equal(store.getSnapshot().cursor, 42);
    assert.equal(store.getSnapshot().ready, true);

    store.disconnect();
    assert.equal(FakeEventSource.instances[0]!.closed, true);
  } finally {
    globalThis.fetch = realFetch;
    if (realEventSource) (globalThis as any).EventSource = realEventSource;
    else delete (globalThis as any).EventSource;
  }
});

test("disconnecting while the snapshot loads does not open a stale stream", async () => {
  const realFetch = globalThis.fetch;
  const realEventSource = globalThis.EventSource;
  FakeEventSource.instances = [];

  let resolveFetch: ((value: Response) => void) | null = null;
  globalThis.fetch = (() =>
    new Promise<Response>((resolve) => {
      resolveFetch = resolve;
    })) as typeof fetch;
  (globalThis as any).EventSource = FakeEventSource;

  try {
    const store = new Store();
    const connecting = store.connect();
    store.disconnect();
    resolveFetch!({ ok: true, json: async () => snapshot(7) } as Response);
    await connecting;

    assert.equal(FakeEventSource.instances.length, 0);
  } finally {
    globalThis.fetch = realFetch;
    if (realEventSource) (globalThis as any).EventSource = realEventSource;
    else delete (globalThis as any).EventSource;
  }
});
