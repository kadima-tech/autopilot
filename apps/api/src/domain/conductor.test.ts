import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import { DatabaseSync } from "node:sqlite";
import {
  buildConductorCandidates,
  normalizeRemoteUrl,
  organizationFromRemote,
  readConductorRepos,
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
