import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import type { Db } from "../db";
import {
  GithubOAuthService,
  githubOAuthBaseUrl,
  parseGithubOAuthSettings,
} from "./github-oauth";
import {
  createGithubClient,
  mapGithubIntegration,
  parseGithubConfig,
  syncGithubIntegration,
} from "./github";
import type { GithubFetchLike } from "./github";

async function makeDb(): Promise<{ db: Db; client: PGlite }> {
  const client = new PGlite();
  await client.waitReady;
  const db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query(sql, params as any[])).rows as T[],
    one: async <T>(sql: string, params: unknown[] = []) => {
      const rows = (await client.query(sql, params as any[])).rows as T[];
      return rows[0] ?? null;
    },
    exec: async (sql: string) => {
      await client.exec(sql);
    },
    tx: async <T>(fn: (inner: Db) => Promise<T>) => fn(db as Db),
    close: async () => {},
  } as Db;
  await db.exec(SCHEMA);
  for (const migration of MIGRATIONS) await db.exec(migration);
  return { db, client };
}

function response(status: number, payload: unknown) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => payload,
    text: async () => JSON.stringify(payload),
    headers: { get: () => null },
  };
}

interface CapturedRequest {
  url: string;
  body: URLSearchParams;
  authorization: string | null;
}

/**
 * A tiny GitHub OAuth transport. It answers the device-code, token and viewer
 * endpoints and records every request so the test can assert what was sent.
 */
function oauthFetch(options: {
  tokenResponses?: unknown[];
  viewer?: unknown;
  repositories?: unknown[];
  issues?: unknown[];
  onRequest?: (request: CapturedRequest) => void;
}): GithubFetchLike {
  const tokenResponses = [...(options.tokenResponses ?? [])];
  return async (url: string, init?: { method?: string; headers?: Record<string, string>; body?: string }) => {
    const body = new URLSearchParams(init?.body ?? "");
    const authorization = init?.headers?.authorization ?? null;
    options.onRequest?.({ url, body, authorization });

    if (url.endsWith("/login/device/code")) {
      return response(200, {
        device_code: "device_test",
        user_code: "ABCD-1234",
        verification_uri: "https://github.com/login/device",
        expires_in: 900,
        interval: 5,
      });
    }
    if (url.endsWith("/login/oauth/access_token")) {
      const next = tokenResponses.shift() ?? { error: "authorization_pending" };
      return response(200, next);
    }
    if (url.endsWith("/user")) {
      return response(200, options.viewer ?? { login: "octocat", id: 1 });
    }
    if (url.includes("/user/repos")) {
      return response(200, options.repositories ?? []);
    }
    if (url.includes("/repos/acme/web/issues")) {
      if (init?.method === "POST") {
        return response(201, {
          id: 99,
          number: 99,
          title: "Created from Autopilot",
          body: "",
          state: "open",
          state_reason: null,
          html_url: "https://github.com/acme/web/issues/99",
          updated_at: "2026-01-02T00:00:00.000Z",
          labels: [],
          assignee: null,
          assignees: [],
        });
      }
      return response(200, options.issues ?? []);
    }
    return response(404, { message: "Not Found" });
  };
}

test("GitHub OAuth settings require a client id and derive the web host from the API base", () => {
  assert.throws(
    () => parseGithubOAuthSettings({}),
    /GITHUB_OAUTH_CLIENT_ID/,
  );
  const settings = parseGithubOAuthSettings({ GITHUB_OAUTH_CLIENT_ID: "client_test" });
  assert.equal(settings.clientId, "client_test");
  assert.equal(settings.scope, "repo");
  assert.equal(settings.baseUrl, "https://github.com");
  assert.equal(
    parseGithubOAuthSettings({ GITHUB_OAUTH_CLIENT_ID: "client_test" }, "https://ghe.example/api/v3")
      .baseUrl,
    "https://ghe.example",
  );
  assert.equal(githubOAuthBaseUrl("https://api.github.com"), "https://github.com");
});

test("the device flow stores an OAuth token on the project connection without exposing it", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, config)
     values ('int_1','proj_1','github','GitHub Issues',$1::jsonb)`,
    [JSON.stringify({ repository: "acme/web", apiBaseUrl: "https://api.github.com" })],
  );

  const requests: CapturedRequest[] = [];
  const fetchImpl = oauthFetch({
    tokenResponses: [
      { error: "authorization_pending" },
      { access_token: "gho_test", token_type: "bearer", scope: "repo read:user" },
    ],
    onRequest: (request) => requests.push(request),
  });
  const service = new GithubOAuthService(db, {
    env: { GITHUB_OAUTH_CLIENT_ID: "client_test" },
    fetchImpl,
  });

  const flow = await service.start({ projectId: "proj_1", integrationId: "int_1" });
  assert.equal(flow.userCode, "ABCD-1234");
  assert.equal(flow.verificationUri, "https://github.com/login/device");
  assert.equal(flow.intervalSeconds, 5);
  assert.equal(requests[0]!.body.get("client_id"), "client_test");
  assert.equal(requests[0]!.body.get("scope"), "repo");

  const pending = await service.poll("proj_1", flow.flowId);
  assert.equal(pending.state, "pending");

  const complete = await service.poll("proj_1", flow.flowId);
  assert.equal(complete.state, "complete");
  if (complete.state !== "complete") throw new Error("unreachable");
  assert.equal(complete.login, "octocat");
  assert.deepEqual(complete.scopes, ["repo", "read:user"]);
  assert.equal(complete.integration.config.hasToken, true);
  assert.equal(complete.integration.config.oauthLogin, "octocat");
  assert.equal(complete.integration.config.tokenSource, "oauth");
  assert.doesNotMatch(JSON.stringify(complete.integration), /gho_test/);

  const row = await db.one<Record<string, any>>(`select * from project_integrations where id = 'int_1'`);
  assert.equal(row?.config.token, "gho_test");
  assert.equal(row?.config.repository, "acme/web");
  assert.equal(row?.config.tokenSource, "oauth");
  assert.deepEqual(row?.config.oauthScopes, ["repo", "read:user"]);
  assert.equal(row?.enabled, true);
  assert.match(requests.at(-1)?.url ?? "", /\/user$/);
  assert.equal(requests.at(-1)?.authorization, "Bearer gho_test");
  await assert.rejects(() => service.poll("proj_1", flow.flowId), /Unknown or expired/);
});

test("a fresh device-flow authorization is immediately usable for issue reads and writes", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);

  const requests: CapturedRequest[] = [];
  const fetchImpl = oauthFetch({
    tokenResponses: [
      {
        access_token: "gho_fresh",
        token_type: "bearer",
        scope: "repo",
        expires_in: 3600,
        refresh_token: "ghr_fresh",
        refresh_token_expires_in: 15_897_600,
      },
    ],
    issues: [
      {
        id: 7,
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
      },
    ],
    onRequest: (request) => requests.push(request),
  });
  const service = new GithubOAuthService(db, {
    env: { GITHUB_OAUTH_CLIENT_ID: "client_test" },
    fetchImpl,
  });

  const flow = await service.start({
    projectId: "proj_1",
    config: { repository: "acme/web" },
  });
  const complete = await service.poll("proj_1", flow.flowId);
  assert.equal(complete.state, "complete");
  if (complete.state !== "complete") throw new Error("unreachable");

  const row = await db.one<Record<string, any>>(
    `select * from project_integrations where project_id = 'proj_1'`,
  );
  assert.equal(row?.config.token, "gho_fresh");
  assert.equal(row?.config.oauthRefreshToken, "ghr_fresh");
  assert.ok(Date.parse(String(row?.config.oauthExpiresAt)) > Date.now());
  assert.equal(row?.status.auth, "connected", "authorization marks the connection connected");
  assert.doesNotMatch(JSON.stringify(mapGithubIntegration(row!)), /gho_fresh|ghr_fresh/);

  const summary = await syncGithubIntegration(db, String(row?.id), { fetchImpl });
  assert.equal(summary.imported, 1, "the stored device-flow token reads issues");
  const imported = await db.one<Record<string, any>>(
    `select * from project_tasks where project_id = 'proj_1'`,
  );
  assert.equal(imported?.external_identifier, "acme/web#1");

  const clientConfig = parseGithubConfig(row!.config);
  const created = await createGithubClient(clientConfig, fetchImpl).createIssue({
    title: "Created from Autopilot",
  });
  assert.equal(created.number, 99, "the same token writes an issue");
  const write = requests.at(-1);
  assert.equal(write?.authorization, "Bearer gho_fresh");
  assert.match(write?.url ?? "", /\/repos\/acme\/web\/issues$/);
});

test("connecting a project with no integration creates the connection after approval", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  const service = new GithubOAuthService(db, {
    env: { GITHUB_OAUTH_CLIENT_ID: "client_test" },
    fetchImpl: oauthFetch({
      tokenResponses: [{ access_token: "gho_created", scope: "repo" }],
    }),
  });

  const flow = await service.start({
    projectId: "proj_1",
    config: {
      repository: "acme/web",
      importIssues: false,
      excludeLabels: ["wontfix"],
    },
  });
  const complete = await service.poll("proj_1", flow.flowId);
  assert.equal(complete.state, "complete");
  if (complete.state !== "complete") throw new Error("unreachable");

  const row = await db.one<Record<string, any>>(`select * from project_integrations where project_id = 'proj_1'`);
  assert.equal(row?.provider, "github");
  assert.equal(row?.config.repository, "acme/web");
  assert.equal(row?.config.importIssues, false);
  assert.deepEqual(row?.config.excludeLabels, ["wontfix"]);
  assert.equal(row?.config.token, "gho_created");
});

test("repository discovery reuses the stored OAuth token and never returns it", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, config)
     values ('int_1','proj_1','github','GitHub Issues',$1::jsonb)`,
    [JSON.stringify({ token: "gho_test", repository: "", apiBaseUrl: "https://api.github.com" })],
  );

  const requests: CapturedRequest[] = [];
  const service = new GithubOAuthService(db, {
    env: { GITHUB_OAUTH_CLIENT_ID: "client_test" },
    fetchImpl: oauthFetch({
      repositories: [
        {
          full_name: "acme/web",
          name: "web",
          owner: { login: "acme" },
          private: true,
          default_branch: "main",
          description: "Storefront",
          html_url: "https://github.com/acme/web",
          pushed_at: "2026-01-01T00:00:00.000Z",
        },
      ],
      onRequest: (request) => requests.push(request),
    }),
  });

  const list = await service.listRepositories("proj_1", { query: "web" });
  assert.deepEqual(list.repositories.map((repo) => repo.fullName), ["acme/web"]);
  assert.equal(requests.at(-1)?.authorization, "Bearer gho_test");
  assert.doesNotMatch(JSON.stringify(list), /gho_test/);

  await assert.rejects(
    () => service.listRepositories("proj_2"),
    /Connect GitHub before choosing a repository/,
  );
});

test("a flow is scoped to its project and an unapproved request stores no token", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(`insert into projects (id, name, slug) values ('proj_2','Storefront','storefront')`);
  const service = new GithubOAuthService(db, {
    env: { GITHUB_OAUTH_CLIENT_ID: "client_test" },
    fetchImpl: oauthFetch({ tokenResponses: [{ error: "access_denied" }] }),
  });

  const flow = await service.start({
    projectId: "proj_1",
    config: { repository: "acme/web" },
  });
  await assert.rejects(() => service.poll("proj_2", flow.flowId), /Unknown or expired/);

  const denied = await service.poll("proj_1", flow.flowId);
  assert.equal(denied.state, "error");
  if (denied.state !== "error") throw new Error("unreachable");
  assert.match(denied.error, /cancelled/i);
  const count = await db.one<Record<string, any>>(
    `select count(*)::int as n from project_integrations`,
  );
  assert.equal(Number(count?.n ?? 0), 0, "an unapproved flow creates no integration");
});

test("a missing client id fails before a device code is requested", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  let called = false;
  const service = new GithubOAuthService(db, {
    env: {},
    fetchImpl: async () => {
      called = true;
      return response(500, {});
    },
  });
  await assert.rejects(
    () => service.start({ projectId: "proj_1", config: { repository: "acme/web" } }),
    /GITHUB_OAUTH_CLIENT_ID/,
  );
  assert.equal(called, false);
});

test("the public integration view marks OAuth connections and still hides the credential", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  const row = {
    id: "int_1",
    project_id: "proj_1",
    provider: "github",
    name: "GitHub Issues",
    enabled: true,
    status: {},
    config: {
      token: "gho_secret",
      tokenSource: "oauth",
      oauthLogin: "octocat",
      oauthScopes: ["repo"],
      oauthConnectedAt: "2026-01-01T00:00:00.000Z",
      oauthAvailable: true,
      repository: "acme/web",
    },
  };
  const view = mapGithubIntegration(row);
  assert.equal((view.config as Record<string, unknown>).hasToken, true);
  assert.equal((view.config as Record<string, unknown>).tokenSource, "oauth");
  assert.equal((view.config as Record<string, unknown>).oauthLogin, "octocat");
  assert.doesNotMatch(JSON.stringify(view), /gho_secret/);
});

test("a GitHub OAuth App without device flow gets an actionable error", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  const service = new GithubOAuthService(db, {
    env: { GITHUB_OAUTH_CLIENT_ID: "client_test" },
    fetchImpl: async () => response(200, { error: "device_flow_disabled" }),
  });
  await assert.rejects(
    () => service.start({ projectId: "proj_1", config: { repository: "acme/web" } }),
    /Device Flow is not enabled/,
  );
});
