import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { DatabaseSync } from "node:sqlite";
import type { ConductorProjectCandidate, EventInput } from "@autopilot/contracts";
import type { Db } from "../db";
import { configureAttachmentStore } from "./attachments";
import {
  buildConductorCandidates,
  conductorAdapter,
  conductorModel,
  conductorWorkstreamStatus,
  normalizeRemoteUrl,
  organizationFromRemote,
  prepareConductorChatAttachments,
  readConductorChatMessages,
  readConductorRepos,
  readConductorSessions,
  readConductorWorkspaceChanges,
  readConductorWorkspaces,
  syncConductorWorkspaces,
  type ConductorChatMessage,
  type ConductorRepoRow,
  type ExistingProjectRow,
} from "./conductor";

/** A real 1x1 PNG, so attachment sniffing matters rather than the extension. */
const PNG_1X1 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAFgwJ/lz1nWQAAAABJRU5ErkJggg==";

test("organizationFromRemote understands https, scp and ssh remotes", () => {
  assert.equal(organizationFromRemote("https://github.com/kadima-tech/back-office.git"), "kadima-tech");
  assert.equal(organizationFromRemote("git@github.com:kadima-tech/storefront.git"), "kadima-tech");
  assert.equal(organizationFromRemote("ssh://git@gitlab.com/veedstudio/app.git"), "veedstudio");
  assert.equal(organizationFromRemote("https://gitlab.com/group/subgroup/repo.git"), "group");
  assert.equal(organizationFromRemote("/Volumes/Code/acme/back-office"), null);
  assert.equal(organizationFromRemote(null), null);
});

test("normalizeRemoteUrl makes equivalent spellings compare equal", () => {
  assert.equal(
    normalizeRemoteUrl("https://github.com/Kadima-Tech/Back-Office.git"),
    normalizeRemoteUrl("git@github.com:kadima-tech/back-office.git"),
  );
  assert.notEqual(
    normalizeRemoteUrl("https://github.com/kadima-tech/back-office.git"),
    normalizeRemoteUrl("https://github.com/kadima-tech/storefront.git"),
  );
});

function row(overrides: Partial<ConductorRepoRow> = {}): ConductorRepoRow {
  return {
    id: "repo-1",
    name: "back-office",
    remoteUrl: "https://github.com/kadima-tech/back-office.git",
    rootPath: "/tmp/back-office",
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
    slug: "back-office",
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
            path: "/tmp/back-office/warsaw-v2",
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
      path: "/tmp/back-office/warsaw-v2",
      state: "ready",
      archived: false,
      updatedAt: "2026-11-08T01:00:00.000Z",
      status: "in-progress",
      session: null,
      remoteUrl: "https://github.com/kadima-tech/back-office.git",
      changes: null,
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
    [existing({ remoteUrl: "git@github.com:kadima-tech/back-office.git" })],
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
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-"));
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
      .run("r1", "https://github.com/kadima-tech/back-office.git", "back-office", "main", "/tmp/back-office", 0, 0);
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
      name: "back-office",
      remoteUrl: "https://github.com/kadima-tech/back-office.git",
      rootPath: "/tmp/back-office",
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
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-ws-"));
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
      "/tmp/back-office/warsaw-v2",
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
      "/tmp/back-office/tokyo",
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
        path: "/tmp/back-office/warsaw-v2",
        state: "ready",
        status: "in-progress",
        activeSessionId: null,
        archived: false,
        updatedAt: "2026-11-08T01:00:00.000Z",
      },
      {
        id: "tokyo",
        repositoryId: "r1",
        name: "tokyo",
        branch: "old-experiment",
        baseBranch: "main",
        path: "/tmp/back-office/tokyo",
        state: "archived",
        status: "in-progress",
        activeSessionId: null,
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
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-chat-"));
  const dbPath = path.join(dir, "conductor.db");
  const imagePath = path.join(dir, "shot.png");
  await writeFile(imagePath, Buffer.from(PNG_1X1, "base64"));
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
      create table attachments (
        id text primary key,
        type text,
        original_name text,
        path text,
        is_draft integer default 0,
        session_message_id text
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
    database
      .prepare(
        `insert into attachments (id, type, original_name, path, is_draft, session_message_id)
         values (?,?,?,?,?,?)`,
      )
      .run("a1", "image", "shot.png", imagePath, 0, "m1");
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
    assert.deepEqual(chat.get("w-open")?.[0]?.attachments, [
      { id: "a1", type: "image", name: "shot.png", path: imagePath },
    ]);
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

test("prepareConductorChatAttachments reads mentioned images and leaves missing files readable", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-images-"));
  const imagePath = path.join(dir, "shot.png");
  await writeFile(imagePath, Buffer.from(PNG_1X1, "base64"));
  try {
    const ready = await prepareConductorChatAttachments({
      id: "m1",
      sessionId: "s1",
      role: "user",
      text: "@⟦shot.png⟧(attachment:a1) why is this broken?",
      createdAt: "2026-11-08T10:00:00.000Z",
      attachments: [{ id: "a1", type: "image", name: "shot.png", path: imagePath }],
    });
    assert.equal(ready.text, "why is this broken?");
    assert.equal(ready.prepared.length, 1);
    assert.equal(ready.prepared[0]?.name, "shot.png");
    assert.equal(ready.prepared[0]?.mimeType, "image/png");

    const missing = await prepareConductorChatAttachments({
      id: "m2",
      sessionId: "s1",
      role: "user",
      text: "@⟦gone.png⟧(attachment:a2) still relevant",
      createdAt: "2026-11-08T10:01:00.000Z",
      attachments: [
        { id: "a2", type: "image", name: "gone.png", path: path.join(dir, "missing.png") },
      ],
    });
    assert.equal(missing.text, "@gone.png still relevant");
    assert.deepEqual(missing.prepared, []);
  } finally {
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
      external_path?: string;
      has_runs?: boolean;
    }>;
    events?: Set<string>;
    importedChat?: Set<string>;
    /** Imported event rows the sync may repair, keyed by the fake workstream id. */
    eventRows?: Array<{
      seq: number;
      workstream_id: string;
      type: string;
      actor_id?: string;
      payload: unknown;
    }>;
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
      stats: unknown;
      imported_session: unknown;
      external_path: string | null;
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
      stats: {},
      imported_session: null,
      external_path: ws.external_path ?? null,
      has_runs: ws.has_runs ?? false,
    });
  }
  const events = options.events ?? new Set<string>();
  const importedChat = options.importedChat ?? new Set<string>();
  const eventRows = options.eventRows ?? [];
  const inserts: unknown[][] = [];
  const updates: unknown[][] = [];
  const workstreamUpdates: unknown[][] = [];
  const attachmentInserts: unknown[][] = [];

  const run = async (sql: string, params: unknown[] = []): Promise<any[]> => {
    if (sql.includes("from projects p")) return projectRows;
    if (sql.includes("select seq, payload from events")) {
      return eventRows.filter(
        (row) =>
          row.workstream_id === String(params[0]) &&
          row.type === "user.message" &&
          (row.actor_id ?? "system:conductor") === "system:conductor",
      );
    }
    if (sql.includes("update events set payload")) {
      const row = eventRows.find((candidate) => candidate.seq === Number(params[0]));
      if (row) row.payload = JSON.parse(String(params[1] ?? "{}"));
      return [];
    }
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
          status: ws.status,
          stats: ws.stats,
          imported_session: ws.imported_session,
          external_path: ws.external_path,
          has_runs: ws.has_runs,
          has_events: events.has(ws.external_id),
          has_imported_chat: importedChat.has(ws.external_id),
          has_unresolved_images: eventRows.some(
            (row) =>
              row.workstream_id === ws.id &&
              row.type === "user.message" &&
              JSON.stringify(row.payload).includes("⟦"),
          ),
        }));
    }
    if (sql.includes("update workstreams")) {
      workstreamUpdates.push(params);
      const ws = [...workstreams.values()].find((row) => row.id === String(params[0]));
      if (!ws) return [];
      ws.title = String(params[1]);
      ws.branch = String(params[2]);
      ws.base_branch = String(params[3]);
      ws.status = String(params[4] ?? ws.status);
      ws.stats = JSON.parse(String(params[5] ?? "{}"));
      ws.imported_session = params[6] == null ? null : JSON.parse(String(params[6]));
      ws.external_path = params[7] == null ? null : String(params[7]);
      return [{ id: ws.id }];
    }
    if (sql.includes("insert into attachments")) {
      attachmentInserts.push(params);
      return [];
    }
    if (sql.includes("insert into workstreams")) {
      const externalId = String(params[7] ?? "");
      inserts.push(params);
      if (workstreams.has(externalId)) return [];
      const created = {
        id: String(params[0]),
        project_id: String(params[1]),
        external_id: externalId,
        title: String(params[3]),
        branch: String(params[5]),
        base_branch: String(params[6]),
        status: String(params[4] ?? "queued"),
        stats: JSON.parse(String(params[10] ?? "{}")),
        imported_session: params[8] == null ? null : JSON.parse(String(params[8])),
        external_path: params[9] == null ? null : String(params[9]),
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
    attachmentInserts,
    workstreams,
    events,
    importedChat,
    eventRows,
  };
}

function syncCandidate(): ConductorProjectCandidate {
  return {
    externalId: "repo-1",
    name: "back-office",
    slug: "back-office",
    organization: "kadima-tech",
    remoteUrl: "https://github.com/kadima-tech/back-office.git",
    rootPath: "/tmp/back-office",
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
        path: "/tmp/back-office/warsaw-v2",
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
  assert.deepEqual(fake.inserts[0]!.slice(1, 8), [
    "proj_1",
    "repo_1",
    "warsaw-v2",
    "running",
    "scroll-to-bottom-btn",
    "main",
    "w-open",
  ]);
  // An imported branch with changes is running, even before Autopilot runs on it.
  assert.equal(fake.workstreams.get("w-open")?.status, "running");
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
        status: "running",
        adapter: null,
        harness: null,
        model: null,
        sessionId: null,
        remoteUrl: "https://github.com/kadima-tech/back-office.git",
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
  assert.equal(repaired.status, "running");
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
  assert.equal(fake.workstreams.get("w-archived")?.status, "running");
  assert.deepEqual(fake.appended[0]?.payload, {
    source: "conductor",
    workspaceId: "w-archived",
    workspaceName: "tokyo",
    branch: "old-experiment",
    baseBranch: "main",
    state: "archived",
    status: "running",
    adapter: null,
    harness: null,
    model: null,
    sessionId: null,
    remoteUrl: "https://github.com/kadima-tech/back-office.git",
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

test("syncConductorWorkspaces imports the images Conductor mentioned in a prompt", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-sync-images-"));
  // Imported images are written to the content-addressed store, not the database.
  configureAttachmentStore(dir);
  const imagePath = path.join(dir, "shot.png");
  await writeFile(imagePath, Buffer.from(PNG_1X1, "base64"));
  try {
    const candidate = syncCandidate();
    const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }]);
    const chatMessages = new Map<string, ConductorChatMessage[]>([
      [
        "w-open",
        [
          chatMessage({
            text: "@⟦shot.png⟧(attachment:a1) Why is this broken?",
            attachments: [{ id: "a1", type: "image", name: "shot.png", path: imagePath }],
          }),
        ],
      ],
    ]);

    const result = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
      candidates: [candidate],
      projectIds: ["proj_1"],
      chatMessages,
    });

    assert.deepEqual(result, { projects: 1, workstreams: 1, repaired: 0, history: 1, messages: 1 });
    const payload = fake.appended[1]?.payload as {
      text: string;
      attachments: Array<{ name: string; mimeType: string }>;
    };
    assert.equal(payload.text, "Why is this broken?");
    assert.equal(payload.attachments.length, 1);
    assert.equal(payload.attachments[0]?.name, "shot.png");
    assert.equal(payload.attachments[0]?.mimeType, "image/png");
    assert.equal(fake.attachmentInserts.length, 1);
    assert.equal(fake.attachmentInserts[0]?.[4], "shot.png");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("syncConductorWorkspaces backfills images into an already imported transcript", async () => {
  const storeDir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-sync-images-"));
  configureAttachmentStore(storeDir);
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-backfill-"));
  const imagePath = path.join(dir, "shot.png");
  await writeFile(imagePath, Buffer.from(PNG_1X1, "base64"));
  try {
    const candidate = syncCandidate();
    const rawText = "@⟦shot.png⟧(attachment:a1) Why is this broken?";
    const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }], {
      workstreams: [
        {
          id: "ws_w-open",
          external_id: "w-open",
          title: "warsaw-v2",
          branch: "scroll-to-bottom-btn",
          status: "running",
          external_path: "/tmp/back-office/warsaw-v2",
        },
      ],
      events: new Set(["w-open"]),
      importedChat: new Set(["w-open"]),
      eventRows: [
        {
          seq: 5,
          workstream_id: "ws_w-open",
          type: "user.message",
          payload: { text: rawText, attachments: [] },
        },
      ],
    });
    const chatMessages = new Map<string, ConductorChatMessage[]>([
      [
        "w-open",
        [
          chatMessage({
            text: rawText,
            attachments: [{ id: "a1", type: "image", name: "shot.png", path: imagePath }],
          }),
        ],
      ],
    ]);

    const result = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
      candidates: [candidate],
      projectIds: ["proj_1"],
      chatMessages,
    });

    assert.equal(result.messages, 1);
    assert.equal(fake.attachmentInserts.length, 1);
    const repaired = fake.eventRows[0]?.payload as {
      text: string;
      attachments: Array<{ name: string }>;
    };
    assert.equal(repaired.text, "Why is this broken?");
    assert.equal(repaired.attachments.length, 1);
    assert.equal(repaired.attachments[0]?.name, "shot.png");

    // The marker is gone, so the next sync does not insert the image twice.
    const again = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
      candidates: [candidate],
      projectIds: ["proj_1"],
      chatMessages,
    });
    assert.equal(again.messages, 0);
    assert.equal(fake.attachmentInserts.length, 1);
  } finally {
    await rm(dir, { recursive: true, force: true });
    await rm(storeDir, { recursive: true, force: true });
  }
});

test("syncConductorWorkspaces backfills chat for workspaces imported without it", async () => {
  const candidate = syncCandidate();
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }], {
    workstreams: [
      {
        id: "ws_old",
        external_id: "w-open",
        title: "warsaw-v2",
        branch: "scroll-to-bottom-btn",
        status: "running",
        external_path: "/tmp/back-office/warsaw-v2",
      },
    ],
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


test("Conductor harness names map onto the adapters Autopilot can drive", () => {
  assert.equal(conductorAdapter("claude", "sonnet"), "claude");
  assert.equal(conductorAdapter("codex", "gpt-5.4"), "codex");
  assert.equal(conductorAdapter("acp", "opencode:openrouter/z-ai/glm-5.2"), "opencode");
  assert.equal(conductorAdapter("acp", "some-other-agent"), null);
  assert.equal(conductorAdapter("cursor", "grok-4.7"), null);
  assert.equal(conductorAdapter(null, null), null);

  // Autopilot prefixes the adapter with a slash; Conductor uses a colon.
  assert.equal(conductorModel("opencode:openrouter/z-ai/glm-5.2"), "opencode/openrouter/z-ai/glm-5.2");
  assert.equal(conductorModel("sonnet"), "sonnet");
  assert.equal(conductorModel(null), null);
});

test("Conductor workspace statuses become honest workstream stages", () => {
  const changed = { filesChanged: 2, additions: 10, deletions: 1 };
  const empty = { filesChanged: 0, additions: 0, deletions: 0 };

  assert.equal(conductorWorkstreamStatus("backlog", empty), "backlog");
  assert.equal(conductorWorkstreamStatus("in-progress", changed), "running");
  // An "in progress" workspace that has not produced a change yet is backlog.
  assert.equal(conductorWorkstreamStatus("in-progress", empty), "backlog");
  assert.equal(conductorWorkstreamStatus("in-review", changed), "ready_for_review");
  assert.equal(conductorWorkstreamStatus("done", changed), "done");
  assert.equal(conductorWorkstreamStatus("canceled", empty), "cancelled");
  // Unknown source vocabulary falls back to the checkout, never "imported".
  assert.equal(conductorWorkstreamStatus("something-new", empty), "backlog");
  assert.equal(conductorWorkstreamStatus("something-new", null), "running");
});

test("readConductorSessions carries the active session's harness, model and id", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-session-"));
  const dbPath = path.join(dir, "conductor.db");
  const database = new DatabaseSync(dbPath);
  try {
    database.exec(`
      create table sessions (
        id text primary key,
        workspace_id text,
        model text,
        agent_type text,
        claude_session_id text,
        updated_at text
      );
    `);
    const insert = database.prepare(
      `insert into sessions (id, workspace_id, model, agent_type, claude_session_id, updated_at)
       values (?,?,?,?,?,?)`,
    );
    insert.run("s1", "w1", "sonnet", "claude", "claude-session-1", "2026-11-08T10:00:00.000Z");
    insert.run(
      "s2",
      "w1",
      "opencode:openrouter/z-ai/glm-5.2",
      "acp",
      "conductor-opencode-db:ses_123",
      "2026-11-08T11:00:00.000Z",
    );
    insert.run("s3", "w2", "gpt-5.4", "codex", "codex-thread", "2026-11-08T12:00:00.000Z");

    const rows = await readConductorSessions(dbPath, ["w1", "w2"]);
    assert.equal(rows.length, 3);
    const latest = rows.find((row) => row.id === "s2");
    assert.deepEqual(latest, {
      workspaceId: "w1",
      id: "s2",
      harness: "acp",
      adapter: "opencode",
      model: "opencode/openrouter/z-ai/glm-5.2",
      sessionId: "conductor-opencode-db:ses_123",
    });
  } finally {
    database.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test("readConductorWorkspaceChanges reads committed and uncommitted changes", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-conductor-diff-"));
  try {
    await mkdir(path.join(dir, ".git"));
    const calls: string[][] = [];
    const runner = async (_cwd: string, args: string[]) => {
      calls.push(args);
      if (args[0] === "diff") return "3\t1\tsrc/a.ts\n-\t-\timage.png";
      if (args[0] === "status") return "?? notes/new.md";
      return "";
    };

    assert.deepEqual(await readConductorWorkspaceChanges(dir, "main", runner), {
      filesChanged: 3,
      additions: 3,
      deletions: 1,
    });
    assert.deepEqual(calls[0], ["diff", "--numstat", "main"]);
    assert.deepEqual(calls[1], ["status", "--porcelain"]);
    assert.equal(await readConductorWorkspaceChanges(null, "main", runner), null);
    assert.equal(await readConductorWorkspaceChanges("/does/not/exist", "main", runner), null);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("syncConductorWorkspaces keeps the imported session and change summary", async () => {
  const base = syncCandidate();
  const candidate: ConductorProjectCandidate = {
    ...base,
    workspaces: base.workspaces.map((workspace) =>
      workspace.id === "w-open"
        ? {
            ...workspace,
            status: "in-review",
            session: {
              id: "session-1",
              harness: "claude",
              adapter: "claude",
              model: "sonnet",
              sessionId: "claude-session-1",
            },
          }
        : workspace,
    ),
  };
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }]);
  const changes = new Map([
    ["w-open", { filesChanged: 4, additions: 31, deletions: 2 }],
  ]);

  const result = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map(),
    workspaceChanges: changes,
    readChanges: false,
  });

  assert.deepEqual(result, { projects: 1, workstreams: 1, repaired: 0, history: 1, messages: 0 });
  // status, imported_session, stats occupy the middle of the insert.
  assert.equal(fake.inserts[0]?.[4], "ready_for_review");
  assert.equal(fake.inserts[0]?.[9], "/tmp/back-office/warsaw-v2");
  assert.deepEqual(JSON.parse(String(fake.inserts[0]?.[8])), {
    id: "session-1",
    harness: "claude",
    adapter: "claude",
    model: "sonnet",
    sessionId: "claude-session-1",
  });
  assert.deepEqual(JSON.parse(String(fake.inserts[0]?.[10])), {
    filesChanged: 4,
    additions: 31,
    deletions: 2,
  });
  assert.deepEqual(fake.appended[0]?.payload, {
    source: "conductor",
    workspaceId: "w-open",
    workspaceName: "warsaw-v2",
    branch: "scroll-to-bottom-btn",
    baseBranch: "main",
    state: "ready",
    status: "ready_for_review",
    stats: { filesChanged: 4, additions: 31, deletions: 2 },
    adapter: "claude",
    harness: "claude",
    model: "sonnet",
    sessionId: "claude-session-1",
    remoteUrl: "https://github.com/kadima-tech/back-office.git",
    hasChanges: true,
  });

  const again = await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map(),
    workspaceChanges: changes,
    readChanges: false,
  });
  assert.deepEqual(again, { projects: 1, workstreams: 0, repaired: 0, history: 0, messages: 0 });
});

test("syncConductorWorkspaces puts an empty in-progress workspace in backlog", async () => {
  const base = syncCandidate();
  const candidate: ConductorProjectCandidate = {
    ...base,
    workspaces: base.workspaces.map((workspace) =>
      workspace.id === "w-open" ? { ...workspace, status: "in-progress" } : workspace,
    ),
  };
  const fake = fakeSyncDb([{ id: "proj_1", external_id: "repo-1", repo_id: "repo_1" }]);

  await syncConductorWorkspaces(fake.db, fake.appendEvent, {
    candidates: [candidate],
    projectIds: ["proj_1"],
    chatMessages: new Map(),
    workspaceChanges: new Map([["w-open", { filesChanged: 0, additions: 0, deletions: 0 }]]),
    readChanges: false,
  });

  assert.equal(fake.inserts[0]?.[4], "backlog");
  assert.equal(fake.workstreams.get("w-open")?.status, "backlog");
});
