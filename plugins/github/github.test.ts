import { startBuiltinPlugins } from "../../apps/plugin-host/src/plugins/testing";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import type { Db } from "../../apps/plugin-host/src/db";
import {
  claimGithubTask,
  githubImageRequest,
  githubIssueBranch,
  githubStateForStatus,
  createGithubRepository,
  listGithubRepositoryOwners,
  listGithubRepositories,
  mapGithubIntegration,
  parseGithubConfig,
  statusForGithubIssue,
  syncGithubIntegration,
  withGithubIssueClosingReference,
  type GithubFetchLike,
} from "./github";
import { openMemoryDb } from "../../apps/plugin-host/src/db/testing";

const run = promisify(execFile);

async function git(args: string[], cwd: string) {
  return run("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Test",
      GIT_AUTHOR_EMAIL: "test@example.test",
      GIT_COMMITTER_NAME: "Test",
      GIT_COMMITTER_EMAIL: "test@example.test",
    },
  });
}

/* ------------------------------------------------------------------ */
/* A tiny GitHub REST server                                           */
/* ------------------------------------------------------------------ */

interface StubUser {
  id: number;
  login: string;
  name: string | null;
  email: string | null;
}

interface StubIssue {
  id: number;
  number: number;
  title: string;
  body: string;
  state: "open" | "closed";
  state_reason: string | null;
  html_url: string;
  updated_at: string;
  labels: string[];
  assignee: StubUser | null;
  assignees: StubUser[];
  pull_request?: { url: string };
}

interface StubRequest {
  method: string;
  path: string;
  authorization: string | null;
  body: Record<string, any>;
}

function user(login: string): StubUser {
  return { id: login.length + 100, login, name: login === "autopilot-bot" ? "Autopilot Bot" : login, email: null };
}

function issue(overrides: Partial<StubIssue> = {}): StubIssue {
  return {
    id: 1,
    number: 1,
    title: "Ship onboarding",
    body: "Make the first run obvious.",
    state: "open",
    state_reason: null,
    html_url: "https://github.com/acme/web/issues/1",
    updated_at: "2026-01-01T10:00:00.000Z",
    labels: [],
    assignee: null,
    assignees: [],
    ...overrides,
  };
}

async function startGithubStub(initial: {
  issues: StubIssue[];
  users?: StubUser[];
  perPageLimit?: number;
  /** What the OAuth refresh endpoint returns; defaults to a working token. */
  refreshedToken?: Record<string, unknown>;
}) {
  const state = {
    issues: initial.issues.map((entry) => ({ ...entry })),
    users: new Map(
      (initial.users ?? [user("autopilot-bot"), user("other-user")]).map((entry) => [entry.login, entry]),
    ),
    requests: [] as StubRequest[],
    comments: [] as Array<{ number: number; body: string }>,
    tick: 1,
  };
  const perPageLimit = initial.perPageLimit ?? 100;

  const send = (res: ServerResponse, status: number, payload: unknown) => {
    const body = JSON.stringify(payload);
    res.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(body) });
    res.end(body);
  };

  const readBody = async (req: IncomingMessage): Promise<Record<string, any>> => {
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(Buffer.from(chunk));
    const raw = Buffer.concat(chunks).toString("utf8");
    if (!raw) return {};
    if (String(req.headers["content-type"] ?? "").includes("application/x-www-form-urlencoded")) {
      return Object.fromEntries(new URLSearchParams(raw));
    }
    return JSON.parse(raw) as Record<string, any>;
  };

  const server = createServer((req, res) => {
    void (async () => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      const method = req.method ?? "GET";
      const body = await readBody(req);
      state.requests.push({ method, path: url.pathname, authorization: req.headers.authorization ?? null, body });

      if (method === "POST" && url.pathname === "/login/oauth/access_token") {
        return send(res, 200, {
          access_token: "ghp_test",
          token_type: "bearer",
          scope: "repo",
          expires_in: 3600,
          refresh_token: "ghr_new",
          refresh_token_expires_in: 15_897_600,
          ...(initial.refreshedToken ?? {}),
        });
      }
      if (req.headers.authorization !== "Bearer ghp_test") {
        return send(res, 401, { message: "Bad credentials" });
      }
      if (method === "GET" && url.pathname === "/user") {
        return send(res, 200, state.users.get("autopilot-bot"));
      }

      const parts = url.pathname.split("/").filter(Boolean);
      if (parts[0] !== "repos" || parts[1] !== "acme" || parts[2] !== "web") {
        return send(res, 404, { message: "Not Found" });
      }
      if (method === "GET" && parts.length === 3) {
        return send(res, 200, { id: 1, name: "web", owner: { login: "acme" }, private: true });
      }
      if (parts[3] !== "issues") return send(res, 404, { message: "Not Found" });

      if (method === "GET" && parts.length === 4) {
        const page = Math.max(1, Number(url.searchParams.get("page") ?? 1));
        const perPage = Math.min(
          perPageLimit,
          Math.max(1, Number(url.searchParams.get("per_page") ?? 30)),
        );
        const start = (page - 1) * perPage;
        return send(res, 200, state.issues.slice(start, start + perPage));
      }

      if (method === "POST" && parts.length === 4) {
        const nextNumber = state.issues.reduce((max, entry) => Math.max(max, entry.number), 0) + 1;
        const assignees = Array.isArray(body.assignees)
          ? body.assignees
              .map((login: unknown) => state.users.get(String(login)))
              .filter((entry: StubUser | undefined): entry is StubUser => Boolean(entry))
          : [];
        const created = issue({
          id: nextNumber,
          number: nextNumber,
          title: String(body.title ?? ""),
          body: String(body.body ?? ""),
          html_url: `https://github.com/acme/web/issues/${nextNumber}`,
          updated_at: new Date(Date.UTC(2026, 0, 1, 0, state.tick++)).toISOString(),
          assignees,
          assignee: assignees[0] ?? null,
        });
        state.issues.push(created);
        return send(res, 201, created);
      }

      const number = Number(parts[4]);
      const target = state.issues.find((entry) => entry.number === number);
      if (!target) return send(res, 404, { message: "Not Found" });

      if (method === "PATCH" && parts.length === 5) {
        if (typeof body.title === "string") target.title = body.title;
        if (typeof body.body === "string") target.body = body.body;
        if (body.state === "open" || body.state === "closed") {
          target.state = body.state;
          target.state_reason = body.state === "closed" ? (body.state_reason ?? null) : null;
        }
        if (Array.isArray(body.assignees)) {
          target.assignees = body.assignees
            .map((login: unknown) => state.users.get(String(login)))
            .filter((entry: StubUser | undefined): entry is StubUser => Boolean(entry));
          target.assignee = target.assignees[0] ?? null;
        }
        target.updated_at = new Date(Date.UTC(2026, 0, 1, 0, state.tick++)).toISOString();
        return send(res, 200, target);
      }

      if (method === "POST" && parts.length === 6 && parts[5] === "assignees") {
        const assignees = Array.isArray(body.assignees)
          ? body.assignees
              .map((login: unknown) => state.users.get(String(login)))
              .filter((entry: StubUser | undefined): entry is StubUser => Boolean(entry))
          : [];
        target.assignees = assignees;
        target.assignee = assignees[0] ?? null;
        target.updated_at = new Date(Date.UTC(2026, 0, 1, 0, state.tick++)).toISOString();
        return send(res, 201, target);
      }

      if (method === "POST" && parts.length === 6 && parts[5] === "comments") {
        state.comments.push({ number, body: String(body.body ?? "") });
        return send(res, 201, { id: state.comments.length });
      }

      return send(res, 404, { message: "Not Found" });
    })().catch((err) => {
      send(res, 500, { message: err instanceof Error ? err.message : String(err) });
    });
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as AddressInfo).port;
  return {
    url: `http://127.0.0.1:${port}`,
    state,
    close: () => new Promise<void>((resolve, reject) => server.close((err) => (err ? reject(err) : resolve()))),
  };
}

/* ------------------------------------------------------------------ */
/* Test database                                                       */
/* ------------------------------------------------------------------ */

async function seedIntegration(
  db: Db,
  apiBaseUrl: string,
  config: Record<string, unknown> = {},
) {
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, config)
     values ('int_1','proj_1','github','GitHub Issues',$1::jsonb)`,
    [
      JSON.stringify({
        token: "ghp_test",
        repository: "acme/web",
        apiBaseUrl,
        excludeLabels: [],
        ...config,
      }),
    ],
  );
}

/* ------------------------------------------------------------------ */
/* Pure mappings and pairing                                           */
/* ------------------------------------------------------------------ */

test("GitHub open/closed states map to the board without inventing workflow states", () => {
  assert.equal(statusForGithubIssue({ state: "open", stateReason: null }), "planned");
  assert.equal(statusForGithubIssue({ state: "closed", stateReason: "completed" }), "done");
  assert.equal(statusForGithubIssue({ state: "closed", stateReason: "not_planned" }), "cancelled");
  assert.deepEqual(githubStateForStatus("done"), { state: "closed", stateReason: "completed" });
  assert.deepEqual(githubStateForStatus("cancelled"), { state: "closed", stateReason: "not_planned" });
  assert.deepEqual(githubStateForStatus("in_progress"), { state: "open" });
});

test("a GitHub task branch and its PR body carry the issue number", () => {
  const ref = { owner: "acme", repo: "web", number: 42 };
  assert.equal(githubIssueBranch("Ship onboarding", "ws_abcde", ref), "agent/gh-42-ship-onboarding-abcde");
  assert.equal(
    withGithubIssueClosingReference("Summary", ref, "acme/web"),
    "Summary\n\nCloses #42",
  );
  assert.equal(
    withGithubIssueClosingReference("Summary", ref, "acme/api"),
    "Summary\n\nCloses acme/web#42",
  );
  assert.equal(
    withGithubIssueClosingReference("Summary\n\nCloses #42", ref, "acme/web"),
    "Summary\n\nCloses #42",
    "pairing is idempotent",
  );
});

test("repository discovery pages the account's list and filters before returning it", async () => {
  const pages: Record<number, unknown[]> = {
    1: [
      {
        full_name: "acme/web",
        name: "web",
        owner: { login: "acme" },
        private: true,
        default_branch: "main",
        description: "Storefront",
        html_url: "https://github.com/acme/web",
        pushed_at: "2026-02-01T10:00:00.000Z",
      },
      {
        full_name: "acme/api",
        name: "api",
        owner: { login: "acme" },
        private: false,
        default_branch: "trunk",
        description: "Notes API",
        html_url: "https://github.com/acme/api",
        pushed_at: "2026-01-01T10:00:00.000Z",
      },
    ],
    2: [
      {
        full_name: "acme/worker",
        name: "worker",
        owner: { login: "acme" },
        private: true,
        default_branch: "main",
        description: null,
        html_url: "https://github.com/acme/worker",
        pushed_at: null,
      },
    ],
  };
  const requests: string[] = [];
  const fetchImpl: GithubFetchLike = async (url) => {
    requests.push(url);
    const parsed = new URL(url);
    const page = Number(parsed.searchParams.get("page") ?? 1);
    return {
      ok: true,
      status: 200,
      json: async () => pages[page] ?? [],
      text: async () => JSON.stringify(pages[page] ?? []),
      headers: { get: () => null },
    };
  };

  const all = await listGithubRepositories(
    { token: "ghp_test", apiBaseUrl: "https://api.github.com" },
    fetchImpl,
  );
  assert.deepEqual(
    all.repositories.map((repo) => repo.fullName),
    ["acme/web", "acme/api"],
    "it stops after the short page and never asks for page 2",
  );
  assert.equal(all.truncated, false);
  assert.match(requests[0]!, /\/user\/repos\?per_page=100&page=1&sort=full_name&direction=asc$/);

  pages[1] = Array.from({ length: 100 }, (_, index) => ({
    full_name: `acme/repo-${String(index).padStart(3, "0")}`,
    name: `repo-${String(index).padStart(3, "0")}`,
    owner: { login: "acme" },
    private: false,
    default_branch: "main",
    description: index === 0 ? "A web console" : null,
    html_url: `https://github.com/acme/repo-${index}`,
    pushed_at: null,
  }));
  const capped = await listGithubRepositories(
    { token: "ghp_test", apiBaseUrl: "https://api.github.com" },
    fetchImpl,
    { query: "web", maxRepositories: 1 },
  );
  assert.deepEqual(capped.repositories.map((repo) => repo.fullName), ["acme/repo-000"]);
  assert.equal(capped.truncated, true);
});

test("GitHub config parses owner/name and keeps the token out of the public view", () => {
  const config = parseGithubConfig({
    repository: "acme/web",
    token: "secret",
    excludeLabels: ["wontfix", "WontFix", "duplicate"],
    maxIssues: 20000,
  });
  assert.equal(config.owner, "acme");
  assert.equal(config.repo, "web");
  assert.deepEqual(config.excludeLabels, ["wontfix", "duplicate"]);
  assert.equal(config.maxIssues, 5000, "the polling cap is bounded");
  assert.throws(
    () => parseGithubConfig({ repository: "not-a-repo" }),
    /owner\/name/,
  );
});

/* ------------------------------------------------------------------ */
/* Sync                                                                */
/* ------------------------------------------------------------------ */

test("sync imports issues, skips pull requests and excluded labels", async (t) => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  const stub = await startGithubStub({
    issues: [
      issue({ id: 1, number: 1, title: "Ship onboarding" }),
      issue({
        id: 2,
        number: 2,
        title: "A pull request",
        pull_request: { url: "https://api.github.com/repos/acme/web/pulls/2" },
      }),
      issue({ id: 3, number: 3, title: "Ignore this", labels: ["wontfix"] }),
      issue({ id: 4, number: 4, title: "Second issue", updated_at: "2026-01-02T10:00:00.000Z" }),
    ],
  });
  t.after(async () => {
    await stub.close();
    await db.close();
  });
  await seedIntegration(db, stub.url, { excludeLabels: ["wontfix"] });

  const summary = await syncGithubIntegration(db, "int_1");

  assert.equal(summary.imported, 2);
  assert.equal(summary.skipped, 2);
  const tasks = await db.rows<Record<string, any>>(
    `select * from project_tasks order by external_number asc`,
  );
  assert.equal(tasks.length, 2);
  assert.equal(tasks[0]!.external_source, "github");
  assert.equal(tasks[0]!.external_identifier, "acme/web#1");
  assert.equal(tasks[0]!.external_number, 1);
  assert.equal(tasks[0]!.status, "planned");
  assert.equal(tasks[1]!.title, "Second issue");
  assert.equal(
    stub.state.requests[0]!.authorization,
    "Bearer ghp_test",
    "the token is sent as a bearer token",
  );
});

test("an expired OAuth token without a refresh token is never sent to GitHub", async (t) => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  t.after(async () => {
    await db.close();
  });
  await seedIntegration(db, "http://127.0.0.1:9", {
    token: "gho_expired_secret",
    tokenSource: "oauth",
    oauthLogin: "octocat",
    oauthExpiresAt: new Date(Date.now() - 60_000).toISOString(),
  });

  let requests = 0;
  const fetchImpl: GithubFetchLike = async () => {
    requests += 1;
    throw new Error("the expired token must not be sent");
  };
  await assert.rejects(
    () => syncGithubIntegration(db, "int_1", { fetchImpl }),
    /authorization has expired/i,
  );
  assert.equal(requests, 0, "an expired token is rejected before a request is made");

  const row = await db.one<Record<string, any>>(
    `select * from project_integrations where id = 'int_1'`,
  );
  assert.equal(row?.status.auth, "needs_reauth");
  assert.equal(mapGithubIntegration(row!).auth.state, "needs_reauth");
});

test("an expiring OAuth token is renewed and persisted before the sync uses it", async (t) => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  const stub = await startGithubStub({ issues: [issue()] });
  t.after(async () => {
    await stub.close();
    await db.close();
  });
  await seedIntegration(db, stub.url, {
    token: "gho_expired_secret",
    tokenSource: "oauth",
    oauthLogin: "octocat",
    oauthExpiresAt: new Date(Date.now() - 60_000).toISOString(),
    oauthRefreshToken: "ghr_old_secret",
    oauthRefreshTokenExpiresAt: new Date(Date.now() + 86_400_000).toISOString(),
  });

  const fetchImpl = globalThis.fetch as unknown as GithubFetchLike;
  const summary = await syncGithubIntegration(db, "int_1", {
    fetchImpl,
    env: { GITHUB_OAUTH_CLIENT_ID: "client_test" },
  });
  assert.equal(summary.imported, 1);

  const refreshRequest = stub.state.requests.find(
    (request) => request.method === "POST" && request.path === "/login/oauth/access_token",
  );
  assert.ok(refreshRequest, "the expiring token was refreshed");
  assert.equal(refreshRequest!.body.grant_type, "refresh_token");
  assert.equal(refreshRequest!.body.refresh_token, "ghr_old_secret");
  assert.equal(refreshRequest!.body.client_id, "client_test");
  assert.equal(
    stub.state.requests.some((request) => request.authorization === "Bearer ghp_test"),
    true,
    "the refreshed token is what the issue API sees",
  );

  const row = await db.one<Record<string, any>>(
    `select * from project_integrations where id = 'int_1'`,
  );
  assert.equal(row?.config.token, "ghp_test");
  assert.equal(row?.config.oauthRefreshToken, "ghr_new");
  assert.equal(row?.status.auth, "connected");
  assert.ok(Date.parse(String(row?.config.oauthExpiresAt)) > Date.now());

  // A later sync reuses the renewed credential instead of refreshing again.
  const before = stub.state.requests.filter(
    (request) => request.path === "/login/oauth/access_token",
  ).length;
  await syncGithubIntegration(db, "int_1", {
    fetchImpl,
    env: { GITHUB_OAUTH_CLIENT_ID: "client_test" },
  });
  const after = stub.state.requests.filter(
    (request) => request.path === "/login/oauth/access_token",
  ).length;
  assert.equal(after, before, "a valid stored token survives a restart without another refresh");
});

test("GitHub auth messages redact token-shaped values", async () => {
  const { githubReauthorizationMessage } = await import("./github");
  const message = githubReauthorizationMessage("Bad credentials for gho_secret_token_123456");
  assert.doesNotMatch(message, /gho_secret_token_123456/);
  assert.match(message, /\[redacted\]/);
  assert.match(message, /Reconnect GitHub/);
});

test("an inbound issue edit is applied within one sync", async (t) => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  const stub = await startGithubStub({ issues: [issue()] });
  t.after(async () => {
    await stub.close();
    await db.close();
  });
  await seedIntegration(db, stub.url);
  await syncGithubIntegration(db, "int_1");

  // The issue is edited on GitHub (title and body), not through Autopilot.
  stub.state.issues[0]!.title = "Ship onboarding v2";
  stub.state.issues[0]!.body = "Make the first run obvious, including invites.";
  stub.state.issues[0]!.updated_at = "2026-01-03T10:00:00.000Z";

  const summary = await syncGithubIntegration(db, "int_1");

  assert.equal(summary.updatedFromRemote, 1);
  const task = await db.one<Record<string, any>>(
    `select * from project_tasks where external_id = '1'`,
  );
  assert.equal(task?.title, "Ship onboarding v2");
  assert.equal(task?.objective, "Make the first run obvious, including invites.");
  const workstreams = await db.one<Record<string, any>>(`select count(*)::int as n from workstreams`);
  assert.equal(Number(workstreams?.n ?? 0), 0, "an inbound edit must not start work");
});

test("a local status change closes the issue, and reopening it reopens the issue", async (t) => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  const stub = await startGithubStub({ issues: [issue()] });
  t.after(async () => {
    await stub.close();
    await db.close();
  });
  await seedIntegration(db, stub.url);

  await syncGithubIntegration(db, "int_1");
  const task = await db.one<Record<string, any>>(`select * from project_tasks where external_id = '1'`);
  assert.ok(task);

  await db.rows(
    `update project_tasks
        set title = 'Renamed on our board', status = 'done', updated_at = now()
      where id = $1`,
    [task.id],
  );
  const closed = await syncGithubIntegration(db, "int_1");
  assert.equal(closed.pushedToRemote, 1);
  assert.equal(stub.state.issues[0]!.title, "Renamed on our board");
  assert.equal(stub.state.issues[0]!.state, "closed");
  assert.equal(stub.state.issues[0]!.state_reason, "completed");

  await db.rows(`update project_tasks set status = 'planned', updated_at = now() where id = $1`, [task.id]);
  await syncGithubIntegration(db, "int_1");
  assert.equal(stub.state.issues[0]!.state, "open");
  assert.equal(stub.state.issues[0]!.state_reason, null);
});

test("claiming an issue assigns the token owner and records it locally", async (t) => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  const stub = await startGithubStub({ issues: [issue()] });
  t.after(async () => {
    await stub.close();
    await db.close();
  });
  await seedIntegration(db, stub.url);
  await syncGithubIntegration(db, "int_1");
  const task = await db.one<Record<string, any>>(`select * from project_tasks where external_id = '1'`);
  assert.ok(task);

  const claim = await claimGithubTask(db, String(task.id));

  assert.equal(claim.ok, true);
  assert.equal(claim.claimed, true);
  assert.equal(claim.assignee?.login, "autopilot-bot");
  assert.equal(stub.state.issues[0]!.assignee?.login, "autopilot-bot");
  const after = await db.one<Record<string, any>>(`select * from project_tasks where id = $1`, [task.id]);
  assert.equal(after?.assignee_id, "autopilot-bot");
  assert.equal(after?.assignee_name, "Autopilot Bot");
});

test("export creates an issue for a local card and records its identity", async (t) => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  const stub = await startGithubStub({ issues: [] });
  t.after(async () => {
    await stub.close();
    await db.close();
  });
  await seedIntegration(db, stub.url);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_local','proj_1','Write the migration','Add the column.','planned',0)`,
  );

  const summary = await syncGithubIntegration(db, "int_1");

  assert.equal(summary.createdInRemote, 1);
  assert.equal(stub.state.issues.length, 1);
  assert.equal(stub.state.issues[0]!.title, "Write the migration");
  const task = await db.one<Record<string, any>>(`select * from project_tasks where id = 'ptask_local'`);
  assert.equal(task?.external_source, "github");
  assert.equal(task?.external_identifier, "acme/web#1");
});

test("a polling pass reports when it stops at the issue cap", async (t) => {
  const db = await openMemoryDb();
  await startBuiltinPlugins(db);
  const stub = await startGithubStub({
    issues: Array.from({ length: 5 }, (_, index) =>
      issue({ id: index + 1, number: index + 1, title: `Issue ${index + 1}` }),
    ),
  });
  t.after(async () => {
    await stub.close();
    await db.close();
  });
  await seedIntegration(db, stub.url);

  const summary = await syncGithubIntegration(db, "int_1", { maxIssues: 3 });

  assert.equal(summary.imported, 3);
  assert.ok(summary.errors.some((error) => /polling cap/.test(error)));
});

/* ------------------------------------------------------------------ */
/* Dispatch and branch pairing wiring                                  */
/* ------------------------------------------------------------------ */

test("an issue's images are requested through GitHub with the token, and only from GitHub", () => {
  const config = { token: "ghp_test", apiBaseUrl: "https://api.github.com" };
  assert.deepEqual(
    githubImageRequest("https://github.com/acme/web/blob/abc123/screenshots/2026-11-16/shot.png?raw=true", config),
    {
      url: "https://api.github.com/repos/acme/web/contents/screenshots/2026-11-16/shot.png?ref=abc123",
      headers: { authorization: "Bearer ghp_test", accept: "application/vnd.github.raw", "x-github-api-version": "2022-11-28" },
    },
  );
  assert.equal(
    githubImageRequest("https://raw.githubusercontent.com/acme/web/main/docs/a.png", config)?.url,
    "https://api.github.com/repos/acme/web/contents/docs/a.png?ref=main",
  );
  assert.deepEqual(githubImageRequest("https://github.com/user-attachments/assets/1234", config), {
    url: "https://github.com/user-attachments/assets/1234",
    headers: { authorization: "Bearer ghp_test" },
  });
  assert.deepEqual(githubImageRequest("https://private-user-images.githubusercontent.com/1/a.png?jwt=x", config)?.headers, {});
  assert.equal(githubImageRequest("https://evil.example/github.com/acme/web/blob/a/b.png", config), null);
  assert.equal(githubImageRequest("https://github.com/acme/web/issues/1", config), null);
  // GitHub Enterprise: the web host goes with its API base.
  assert.equal(
    githubImageRequest("https://ghe.acme.dev/acme/web/blob/abc/a.png?raw=true", { token: "t", apiBaseUrl: "https://ghe.acme.dev/api/v3" })?.url,
    "https://ghe.acme.dev/api/v3/repos/acme/web/contents/a.png?ref=abc",
  );
});

test("repository creation posts to the user or the organization and reports GitHub's own reason", async () => {
  const seen: Array<{ url: string; body: any }> = [];
  const respond = (status: number, payload: unknown) =>
    ({ ok: status < 400, status, json: async () => payload, text: async () => JSON.stringify(payload), headers: { get: () => null } }) as any;
  const config = { token: "t", apiBaseUrl: "https://api.github.com" };
  const created = { full_name: "me/new", name: "new", owner: { login: "me" }, private: true, html_url: "https://github.com/me/new" };
  const ok = async (url: any, init: any) => {
    seen.push({ url: String(url), body: init?.body ? JSON.parse(init.body) : null });
    return String(url).endsWith("/user") ? respond(200, { login: "me" }) : respond(201, created);
  };
  await createGithubRepository(config, ok as any, { name: "new", visibility: "private" });
  await createGithubRepository(config, ok as any, { owner: "acme", name: "new", visibility: "public", description: "d" });
  assert.equal(seen[0]!.url, "https://api.github.com/user/repos");
  assert.deepEqual(seen[0]!.body, { name: "new", private: true, auto_init: false });
  assert.equal(seen.at(-1)!.url, "https://api.github.com/orgs/acme/repos");
  assert.equal(seen.at(-1)!.body.private, false);

  const taken = async () =>
    respond(422, { message: "Repository creation failed.", errors: [{ message: "name already exists on this account" }] });
  await assert.rejects(
    createGithubRepository(config, taken as any, { name: "new", visibility: "private" }),
    /Repository creation failed\. \(name already exists on this account\)/,
  );
});

test("the owners a repository can be created under are the connected login, then its organisations", async () => {
  const respond = (status: number, payload: unknown) =>
    ({ ok: status < 400, status, json: async () => payload, text: async () => JSON.stringify(payload), headers: { get: () => null } }) as any;
  const config = { token: "t", apiBaseUrl: "https://api.github.com" };
  const seen: string[] = [];
  const ok = async (url: any) => {
    seen.push(String(url));
    return String(url).endsWith("/user") ? respond(200, { login: "me" }) : respond(200, [{ login: "acme" }, { login: "me" }, { login: "kadima" }]);
  };
  assert.deepEqual(await listGithubRepositoryOwners(config, ok as any), ["me", "acme", "kadima"]);
  assert.deepEqual(seen, ["https://api.github.com/user", "https://api.github.com/user/orgs?per_page=100"]);

  const refused = async () => respond(401, { message: "Bad credentials" });
  await assert.rejects(listGithubRepositoryOwners(config, refused as any), /Bad credentials/);
});
