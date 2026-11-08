import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import { DatabaseSync } from "node:sqlite";
import type { ConductorProjectCandidate, EventInput } from "@autopilot/contracts";
import type { Db } from "../db";
import {
  buildConductorCandidates,
  normalizeRemoteUrl,
  organizationFromRemote,
  readConductorChatMessages,
  readConductorRepos,
  readConductorWorkspaces,
  syncConductorWorkspaces,
  type ConductorChatMessage,
  type ConductorRepoRow,
  type ExistingProjectRow,
} from "./conductor";

test("organizationFromRemote understands https, scp and ssh remotes", () => {
  assert.equal(organizationFromRemote("https://github.com/kadima-tech/admin-ui.git"), "kadima-tech");
  assert.equal(organizationFromRemote("git@github.com:kadima-tech/canvas-ai.git"), "kadima-tech");
  assert.equal(organizationFromRemote("ssh://git@gitlab.com/veedstudio/app.git"), "veedstudio");
  assert.equal(organizationFromRemote("https://gitlab.com/group/subgroup/repo.git"), "group");
  assert.equal(organizationFromRemote("/Volumes/Development/Web/Kadima/admin-ui"), null);
  assert.equal(organizationFromRemote(null), null);
});

test("normalizeRemoteUrl makes equivalent spellings compare equal", () => {
  assert.equal(
    normalizeRemoteUrl("https://github.com/Kadima-Tech/Admin-UI.git"),
    normalizeRemoteUrl("git@github.com:kadima-tech/admin-ui.git"),
  );
  assert.notEqual(
    normalizeRemoteUrl("https://github.com/kadima-tech/admin-ui.git"),
    normalizeRemoteUrl("https://github.com/kadima-tech/canvas-ai.git"),
  );
});

function row(overrides: Partial<ConductorRepoRow> = {}): ConductorRepoRow {
  return {
    id: "repo-1",
    name: "admin-ui",
    remoteUrl: "https://github.com/kadima-tech/admin-ui.git",
    rootPath: "/tmp/admin-ui",
    defaultBranch: "main",
    displayOrder: 0,
    hidden: false,
    workspaceCount: 4,
    openWorkspaceCount: 2,
    lastActiveAt: "2026-11-08T01:15:40.547Z",
    ...overrides,
  };
}

function existing(overrides: Partial<ExistingProjectRow> = {}): ExistingProjectRow {
  return {
    id: "proj_1",
    slug: "admin-ui",
    organization: "kadima-tech",
    externalSource: null,
    externalId: null,
    remoteUrl: null,
    ...overrides,
  };
}

test("buildConductorCandidates carries workspace activity and open counts", () => {
  const [candidate] = buildConductorCandidates([row()], [], () => true);
  assert.ok(candidate);
  assert.equal(candidate.organization, "kadima-tech");
  assert.equal(candidate.openWorkspaceCount, 2);
  assert.equal(candidate.workspaceCount, 4);
  assert.equal(candidate.available, true);
  assert.equal(candidate.alreadyImported, false);
  assert.equal(candidate.reason, null);
});

test("buildConductorCandidates carries open workspace rows for import", () => {
  const [candidate] = buildConductorCandidates(
    [
      row({
        workspaces: [
          {
            id: "warsaw-v2",
            repositoryId: "repo-1",
            name: "warsaw-v2",
            branch: "scroll-to-bottom-btn",
            baseBranch: "main",
            path: "/tmp/admin-ui/warsaw-v2",
            state: "ready",
            archived: false,
            updatedAt: "2026-11-08T01:00:00.000Z",
          },
        ],
      }),
    ],
    [],
    () => true,
  );
  assert.ok(candidate);
  assert.deepEqual(candidate.workspaces, [
    {
      id: "warsaw-v2",
      name: "warsaw-v2",
      branch: "scroll-to-bottom-btn",
      baseBranch: "main",
      path: "/tmp/admin-ui/warsaw-v2",
      state: "ready",
      archived: false,
      updatedAt: "2026-11-08T01:00:00.000Z",
    },
  ]);
});

test("buildConductorCandidates detects imports by external id and by remote spelling", () => {
  const byExternal = buildConductorCandidates(
    [row()],
    [existing({ externalSource: "conductor", externalId: "repo-1" })],
    () => true,
  )[0]!;
  assert.equal(byExternal.alreadyImported, true);
  assert.equal(byExternal.existingProjectId, "proj_1");

  const byRemote = buildConductorCandidates(
    [row()],
    [existing({ remoteUrl: "git@github.com:kadima-tech/admin-ui.git" })],
    () => true,
  )[0]!;
  assert.equal(byRemote.alreadyImported, true);
});

test("buildConductorCandidates explains a missing checkout without a remote", () => {
  const [candidate] = buildConductorCandidates(
    [row({ remoteUrl: null, rootPath: "/gone" })],
    [],
    () => false,
  );
  assert.ok(candidate);
  assert.equal(candidate.available, false);
  assert.match(candidate.reason ?? "", /missing and the repository has no remote/);
});

test("readConductorRepos reads the live-shaped catalog and aggregates workspaces", async () => {
  const dir = await mkdtemp(path.join(process.cwd(), ".tmp-conductor-"));
  const dbPath = path.join(dir, "conductor.db");
  const database = new DatabaseSync(dbPath);
  try {
    database.exec(`
      create table repos (
        id text primary key,
        remote_url text,
        name text,
        default_branch text default 'main',
        root_path text,
        display_order integer default 0,
        hidden integer default 0
      );
      create table workspaces (
        local_id text primary key,
        repository_id text,
        state text,
        DEPRECATED_archived integer default 0,
        updated_at text
      );
    `);
    database
      .prepare(`insert into repos (id, remote_url, name, default_branch, root_path, display_order, hidden) values (?,?,?,?,?,?,?)`)
      .run("r1", "https://github.com/kadima-tech/admin-ui.git", "admin-ui", "main", "/tmp/admin-ui", 0, 0);
    database
      .prepare(`insert into repos (id, remote_url, name, default_branch, root_path, display_order, hidden) values (?,?,?,?,?,?,?)`)
      .run("r2", null, "notes", "development", null, 1, 1);
    const insert = database.prepare(
      `insert into workspaces (local_id, repository_id, state, DEPRECATED_archived, updated_at) values (?,?,?,?,?)`,
    );
    insert.run("w1", "r1", "ready", 0, "2026-11-08T01:00:00.000Z");
    insert.run("w2", "r1", "ready", 0, "2026-11-07T01:00:00.000Z");
    insert.run("w3", "r1", "archived", 0, "2026-11-06T01:00:00.000Z");
    insert.run("w4", "r2", "ready", 0, "2026-11-05T01:00:00.000Z");

    const rows = await readConductorRepos(dbPath);
    assert.equal(rows.length, 2);
    assert.deepEqual(rows[0], {
      id: "r1",
      name: "admin-ui",
      remoteUrl: "https://github.com/kadima-tech/admin-ui.git",
      rootPath: "/tmp/admin-ui",
      defaultBranch: "main",
      displayOrder: 0,
      hidden: false,
      workspaceCount: 3,
      openWorkspaceCount: 2,
      lastActiveAt: "2026-11-08T01:00:00.000Z",
    });
    assert.equal(rows[1]!.hidden, true);
    assert.equal(rows[1]!.defaultBranch, "development");
    assert.equal(rows[1]!.openWorkspaceCount, 1);
  } finally {
    database.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test("readConductorWorkspaces reads branches and archived state from the live catalog", async () => {
  const dir = await mkdtemp(path.join(process.cwd(), ".tmp-conductor-ws-"));
  const dbPath = path.join(dir, "conductor.db");
  const database = new DatabaseSync(dbPath);
  try {
    database.exec(`
      create table workspaces (
        local_id text primary key,
        repository_id text,
        name text,
        branch text,
        base_branch text,
        path text,
        state text,
        DEPRECATED_archived integer default 0,
        updated_at text
      );
    `);
    const insert = database.prepare(
      `insert into workspaces
         (local_id, repository_id, name, branch, base_branch, path, state, DEPRECATED_archived, updated_at)
       values (?,?,?,?,?,?,?,?,?)`,
    );
    insert.run(
      "warsaw-v2",
      "r1",
      "warsaw-v2",
      "scroll-to-bottom-btn",
      "main",
      "/tmp/admin-ui/warsaw-v2",
      "ready",
      0,
      "2026-11-08T01:00:00.000Z",
    );
    insert.run(
      "tokyo",
      "r1",
      "tokyo",
      "old-experiment",
      "main",
      "/tmp/admin-ui/tokyo",
      "archived",
      0,
      "2026-11-06T01:00:00.000Z",
    );

    const rows = await readConductorWorkspaces(dbPath);
    assert.deepEqual(rows, [
      {
        id: "warsaw-v2",
        repositoryId: "r1",
        name: "warsaw-v2",
        branch: "scroll-to-bottom-btn",
        baseBranch: "main",
        path: "/tmp/admin-ui/warsaw-v2",
        state: "ready",
        archived: false,
        updatedAt: "2026-11-08T01:00:00.000Z",
      },
      {
        id: "tokyo",
        repositoryId: "r1",
        name: "tokyo",
        branch: "old-experiment",
        baseBranch: "main",
        path: "/tmp/admin-ui/tokyo",
        state: "archived",
        archived: true,
        updatedAt: "2026-11-06T01:00:00.000Z",
      },
    ]);
  } finally {
    database.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test("readConductorChatMessages reads the conversation and skips non-chat events", async () => {
  const dir = await mkdtemp(path.join(process.cwd(), ".tmp-conductor-chat-"));
  const dbPath = path.join(dir, "conductor.db");
  const database = new DatabaseSync(dbPath);
  try {
    database.exec(`
      create table sessions (
        id text primary key,
        workspace_id text
      );
      create table session_messages (
        id text primary key,
        session_id text,
        role text,
        content text,
        created_at text,
        sent_at text,
        cancelled_at text
      );
    `);
    database.prepare(`insert into sessions (id, workspace_id) values (?,?)`).run("s1", "w-open");
    database.prepare(`insert into sessions (id, workspace_id) values (?,?)`).run("s2", "w-open");
    database.prepare(`insert into sessions (id, workspace_id) values (?,?)`).run("s3", "w-other");
    const insert = database.prepare(
      `insert into session_messages (id, session_id, role, content, created_at, sent_at) values (?,?,?,?,?,?)`,
    );
    const assistant = (text: string) =>
      JSON.stringify({
        type: "assistant",
        message: { role: "assistant", content: [{ type: "text", text }] },
      });

    insert.run("m1", "s1", "user", "Fix the bug", "2026-11-08T10:00:00.000Z", "2026-11-08T10:00:00.000Z");
    insert.run("m2", "s1", "assistant", assistant("Fixed it."), "2026-11-08T10:01:00.000Z", "2026-11-08T10:01:00.000Z");
    insert.run(
      "m3",
      "s1",
      "assistant",
      JSON.stringify({
        type: "assistant",
        message: { role: "assistant", content: [{ type: "thinking", thinking: "internal" }] },
      }),
      "2026-11-08T10:02:00.000Z",
      "2026-11-08T10:02:00.000Z",
    );
    insert.run(
      "m4",
      "s1",
      "assistant",
      JSON.stringify({
        type: "assistant",
        message: {
          role: "assistant",
          content: [
            { type: "text", text: "First paragraph." },
            { type: "tool_use", id: "tool-1", name: "Bash", input: {} },
            { type: "text", text: "Second paragraph." },
          ],
        },
      }),
      "2026-11-08T10:03:00.000Z",
      "2026-11-08T10:03:00.000Z",
    );
    // Never sent, so it was not part of the conversation.
    insert.run("m5", "s2", "user", "Draft", "2026-11-08T10:04:00.000Z", null);
    insert.run(
      "m6",
      "s2",
      "assistant",
      JSON.stringify({ type: "error", content: "aborted by user" }),
      "2026-11-08T10:05:00.000Z",
      "2026-11-08T10:05:00.000Z",
    );
    insert.run("m7", "s2", "assistant", "older plain answer", "2026-11-08T10:06:00.000Z", "2026-11-08T10:06:00.000Z");
    insert.run("m8", "s3", "user", "Other workspace", "2026-11-08T10:07:00.000Z", "2026-11-08T10:07:00.000Z");

    const chat = await readConductorChatMessages(dbPath, ["w-open"]);
    assert.deepEqual([...chat.keys()], ["w-open"]);
    assert.deepEqual(
      chat.get("w-open")?.map((message) => ({
        id: message.id,
        role: message.role,
        text: message.text,
        createdAt: message.createdAt,
      })),
      [
        {
          id: "m1",
          role: "user",
          text: "Fix the bug",
          createdAt: "2026-11-08T10:00:00.000Z",
        },
        {
          id: "m2",
          role: "assistant",
          text: "Fixed it.",
          createdAt: "2026-11-08T10:01:00.000Z",
        },
        {
          id: "m4",
          role: "assistant",
          text: "First paragraph.\n\nSecond paragraph.",
          createdAt: "2026-11-08T10:03:00.000Z",
        },
        {
          id: "m6",
          role: "assistant",
          text: "aborted by user",
          createdAt: "2026-11-08T10:05:00.000Z",
        },
        {
          id: "m7",
          role: "assistant",
          text: "older plain answer",
          createdAt: "2026-11-08T10:06:00.000Z",
        },
      ],
    );
  } finally {
    database.close();
    await rm(dir, { recursive: true, force: true });
  }
});

function fakeSyncDb(
  projectRows: Array<Record<string, any>>,
  options: {
    workstreams?: Array<{
      id?: string;
      project_id?: string;
      external_id: string;
      title?: string;
      branch?: string;
      base_branch?: string;
      status?: string;
      has_runs?: boolean;
    }>;
    events?: Set<string>;
    importedChat?: Set<string>;
  } = {},
) {
  const workstreams = new Map<
    string,
    {
      id: string;
      project_id: string;
      external_id: string;
      title: string;
      branch: string;
      base_branch: string;
      status: string;
      has_runs: boolean;
    }
  >();
  for (const ws of options.workstreams ?? []) {
    workstreams.set(ws.external_id, {
      id: ws.id ?? `ws_${ws.external_id}`,
      project_id: ws.project_id ?? "proj_1",
      external_id: ws.external_id,
      title: ws.title ?? ws.external_id,
      branch: ws.branch ?? "branch",
      base_branch: ws.base_branch ?? "main",
      status: ws.status ?? "queued",
      has_runs: ws.has_runs ?? false,
    });
  }
  const events = options.events ?? new Set<string>();
  const importedChat = options.importedChat ?? new Set<string>();
  const inserts: unknown[][] = [];
  const updates: unknown[][] = [];
  const workstreamUpdates: unknown[][] = [];

  const run = async (sql: string, params: unknown[] = []): Promise<any[]> => {
    if (sql.includes("from projects p")) return projectRows;
    if (sql.includes("update projects")) {
      updates.push(params);
      return [];
    }
    if (sql.includes("from workstreams w")) {
      return [...workstreams.values()]
        .filter((ws) => ws.project_id === String(params[0]))
        .map((ws) => ({
          id: ws.id,
          external_id: ws.external_id,
          title: ws.title,
          branch: ws.branch,
          base_branch: ws.base_branch,
          has_runs: ws.has_runs,
          has_events: events.has(ws.external_id),
          has_imported_chat: importedChat.has(ws.external_id),
        }));
    }
    if (sql.includes("update workstreams")) {
      workstreamUpdates.push(params);
      const ws = [...workstreams.values()].find((row) => row.id === String(params[0]));
      if (!ws) return [];
      ws.title = String(params[1]);
      ws.branch = String(params[2]);
      ws.base_branch = String(params[3]);
      ws.status = "imported";
      return [{ id: ws.id }];
    }
    if (sql.includes("insert into workstreams")) {
      const externalId = String(params[6] ?? "");
      inserts.push(params);
      if (workstreams.has(externalId)) return [];
      const created = {
        id: String(params[0]),
        project_id: String(params[1]),
        external_id: externalId,
        title: String(params[3]),
        branch: String(params[4]),
        base_branch: String(params[5]),
        status: "imported",
        has_runs: false,
      };
      workstreams.set(externalId, created);
      return [{ id: created.id }];
    }
    return [];
  };

  const inner = {
    rows: run,
    one: async () => null,
    exec: async () => {},
    close: async () => {},
  } as unknown as Db;
  const db = {
    ...inner,
    tx: async (fn: (db: Db) => Promise<unknown>) => fn(inner),
  } as Db;

  /** Stand-in for EventStore.append: records the events and the workstream's history. */
  const appended: Array<{ workstreamId: string; type: string; payload: unknown; createdAt?: string }> = [];
  const appendEvent = async (workstreamId: string, batch: EventInput[]) => {
    const ws = [...workstreams.values()].find((row) => row.id === workstreamId);
    for (const event of batch) {
      appended.push({
        workstreamId,
        type: event.type,
        payload: event.payload,
        ...(event.createdAt ? { createdAt: event.createdAt } : {}),
      });
      if (event.type === "user.message" || event.type === "agent.message") {
        if (ws) importedChat.add(ws.external_id);
      }
    }
    if (ws) events.add(ws.external_id);
  };

  return {
    db,
    appendEvent,
    appended,
    inserts,
    updates,
    workstreamUpdates,
    workstreams,
    events,
    importedChat,
  };
}

function syncCandidate(): ConductorProjectCandidate {
  return {
    externalId: "repo-1",
    name: "admin-ui",
    slug: "admin-ui",
    organization: "kadima-tech",
    remoteUrl: "https://github.com/kadima-tech/admin-ui.git",
    rootPath: "/tmp/admin-ui",
    rootPathExists: true,
    defaultBranch: "main",
    workspaceCount: 2,
    openWorkspaceCount: 1,
    workspaces: [
      {
        id: "w-open",
        name: "warsaw-v2",
        branch: "scroll-to-bottom-btn",
        baseBranch: "main",
        path: "/tmp/admin-ui/warsaw-v2",
        state: "ready",
        archived: false,
        updatedAt: "2026-11-08T01:00:00.000Z",
      },
      {
        id: "w-archived",
        name: "tokyo",
        branch: "old-experiment",
        baseBranch: "main",
        path: null,
        state: "archived",
        archived: true,
        updatedAt: null,
      },
    ],
    lastActiveAt: "2026-11-08T01:00:00.000Z",
    hidden: false,
    available: true,
    alreadyImported: true,
    existingProjectId: "proj_1",
    reason: null,
  };
}

test("syncConductorWorkspaces imports open workspaces idempotently", async () => {
  const candidate = syncCandidate();
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }]);

  const first = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map(),
  });
  assert.deepEqual(first, { projects: 1, workstreams: 1, repaired: 0, history: 1, messages: 0 });
  assert.equal(fake.inserts.length, 1);
  assert.deepEqual(fake.updates[0], [
    "proj_1",
    2,
    1,
    "2026-11-08T01:00:00.000Z",
  ]);
  assert.deepEqual(fake.inserts[0]!.slice(1, 7), [
    "proj_1",
    "repo_1",
    "warsaw-v2",
    "scroll-to-bottom-btn",
    "main",
    "w-open",
  ]);
  // An imported branch has no run waiting: its honest state is "imported".
  assert.equal(fake.workstreams.get("w-open")?.status, "imported");
  // The import itself is the first history entry.
  assert.deepEqual(fake.appended, [
    {
      workstreamId: fake.workstreams.get("w-open")!.id,
      type: "workstream.imported",
      payload: {
        source: "conductor",
        workspaceId: "w-open",
        workspaceName: "warsaw-v2",
        branch: "scroll-to-bottom-btn",
        baseBranch: "main",
        state: "ready",
      },
    },
  ]);

  // A restart (or a second import) must not duplicate the workspace row or its
  // history entry.
  const second = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map(),
  });
  assert.deepEqual(second, { projects: 1, workstreams: 0, repaired: 0, history: 0, messages: 0 });
  assert.equal(fake.inserts.length, 1);
  assert.equal(fake.appended.length, 1);
});

test("syncConductorWorkspaces repairs workspaces imported before history was recorded", async () => {
  const candidate = syncCandidate();
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }], {
    workstreams: [
      {
        id: "ws_old",
        external_id: "w-open",
        title: "warsaw-v2",
        // The old importer wrote a placeholder branch/state and no events.
        branch: "placeholder",
        status: "queued",
      },
    ],
  });

  const result = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map(),
  });

  assert.deepEqual(result, { projects: 1, workstreams: 0, repaired: 1, history: 1, messages: 0 });
  const repaired = fake.workstreams.get("w-open")!;
  assert.equal(repaired.branch, "scroll-to-bottom-btn");
  assert.equal(repaired.status, "imported");
  assert.equal(fake.inserts.length, 0);
  assert.equal(fake.appended.length, 1);

  // Once the event exists the repair is a no-op, so booting repeatedly is safe.
  const again = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map(),
  });
  assert.deepEqual(again, { projects: 1, workstreams: 0, repaired: 0, history: 0, messages: 0 });
  assert.equal(fake.appended.length, 1);
});

test("syncConductorWorkspaces never rewrites a branch that already has runs", async () => {
  const candidate = syncCandidate();
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }], {
    workstreams: [
      {
        id: "ws_ran",
        external_id: "w-open",
        branch: "keep-this-branch",
        has_runs: true,
      },
    ],
    events: new Set(["w-open"]),
  });

  const result = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map([
      ["w-open", [chatMessage(), chatMessage({ id: "m2", role: "assistant", text: "Fixed it." })]],
    ]),
  });

  assert.deepEqual(result, { projects: 1, workstreams: 0, repaired: 0, history: 0, messages: 0 });
  assert.equal(fake.workstreams.get("w-open")?.branch, "keep-this-branch");
  assert.equal(fake.workstreamUpdates.length, 0);
  assert.equal(fake.appended.length, 0);
});

test("syncConductorWorkspaces repairs a row even if Conductor archived the workspace later", async () => {
  const base = syncCandidate();
  // Only the archived workspace is in this catalog: the open one would be a
  // new import and is not what this test is about.
  const candidate = { ...base, workspaces: base.workspaces.filter((workspace) => workspace.archived) };
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }], {
    workstreams: [
      {
        id: "ws_old",
        external_id: "w-archived",
        title: "tokyo",
        branch: "old-experiment",
        status: "queued",
      },
    ],
  });

  const result = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map(),
  });

  assert.deepEqual(result, { projects: 1, workstreams: 0, repaired: 1, history: 1, messages: 0 });
  assert.equal(fake.workstreams.get("w-archived")?.status, "imported");
  assert.deepEqual(fake.appended[0]?.payload, {
    source: "conductor",
    workspaceId: "w-archived",
    workspaceName: "tokyo",
    branch: "old-experiment",
    baseBranch: "main",
    state: "archived",
  });
});

function chatMessage(overrides: Partial<ConductorChatMessage> = {}): ConductorChatMessage {
  return {
    id: "m1",
    sessionId: "session-1",
    role: "user",
    text: "Fix the bug",
    createdAt: "2026-11-08T10:00:00.000Z",
    ...overrides,
  };
}

test("syncConductorWorkspaces adopts the Conductor chat transcript on import", async () => {
  const candidate = syncCandidate();
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }]);
  const chatMessages = new Map<string, ConductorChatMessage[]>([
    [
      "w-open",
      [
        chatMessage(),
        chatMessage({
          id: "m2",
          role: "assistant",
          text: "Fixed it.",
          createdAt: "2026-11-08T10:01:00.000Z",
        }),
      ],
    ],
  ]);

  const result = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages,
  });

  assert.deepEqual(result, { projects: 1, workstreams: 1, repaired: 0, history: 1, messages: 2 });
  assert.deepEqual(
    fake.appended.map((event) => event.type),
    ["workstream.imported", "user.message", "agent.message"],
  );
  assert.deepEqual(fake.appended[1]?.payload, {
    text: "Fix the bug",
    attachments: [],
  });
  assert.equal(fake.appended[1]?.createdAt, "2026-11-08T10:00:00.000Z");
  assert.deepEqual(fake.appended[2]?.payload, { text: "Fixed it.", final: false });
  assert.equal(fake.appended[2]?.createdAt, "2026-11-08T10:01:00.000Z");
  // The transcript is marked so a restart cannot replay it.
  assert.equal(fake.importedChat.has("w-open"), true);

  const again = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages,
  });
  assert.deepEqual(again, { projects: 1, workstreams: 0, repaired: 0, history: 0, messages: 0 });
  assert.equal(fake.appended.length, 3);
});

test("syncConductorWorkspaces backfills chat for workspaces imported without it", async () => {
  const candidate = syncCandidate();
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }], {
    workstreams: [{ id: "ws_old", external_id: "w-open", branch: "scroll-to-bottom-btn" }],
    events: new Set(["w-open"]),
  });
  const chatMessages = new Map<string, ConductorChatMessage[]>([
    [
      "w-open",
      [
        chatMessage(),
        chatMessage({
          id: "m2",
          role: "assistant",
          text: "Fixed it.",
          createdAt: "2026-11-08T10:01:00.000Z",
        }),
      ],
    ],
  ]);

  const result = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages,
  });

  // The import event already exists, so only the missing transcript is added.
  assert.deepEqual(result, { projects: 1, workstreams: 0, repaired: 0, history: 0, messages: 2 });
  assert.equal(fake.workstreamUpdates.length, 0);
  assert.deepEqual(
    fake.appended.map((event) => event.type),
    ["user.message", "agent.message"],
  );

  const again = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages,
  });
  assert.deepEqual(again, { projects: 1, workstreams: 0, repaired: 0, history: 0, messages: 0 });
  assert.equal(fake.appended.length, 2);
});
