import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../../apps/api/src/db/testing";
import type { SentRequest } from "../../apps/api/src/plugins/testing";
import { github } from "./forge";

const REMOTE = "git@github.com:acme/app.git";

/** GitHub answering `/user` and one comparison; returns the comparison URLs it was asked for, and records each request in `sent`. */
function fakeGitHub(t: { after(fn: () => void): void }, comparison: { status?: number; body: unknown }, sent: SentRequest[] = []) {
  const saved = process.env.GITHUB_TOKEN;
  const realFetch = globalThis.fetch;
  t.after(() => {
    if (saved === undefined) delete process.env.GITHUB_TOKEN;
    else process.env.GITHUB_TOKEN = saved;
    globalThis.fetch = realFetch;
    github.useAccountCredential(null);
  });
  process.env.GITHUB_TOKEN = "ghp_test";
  github.useAccountCredential(null);
  const asked: string[] = [];
  globalThis.fetch = (async (url: string, init?: { method?: string; body?: string; headers?: Record<string, string> }) => {
    assert.equal(init?.headers?.authorization, "Bearer ghp_test");
    if (url.endsWith("/user")) return new Response(JSON.stringify({ login: "octo" }));
    asked.push(url);
    sent.push({ url, method: init?.method ?? "GET", body: init?.body ? JSON.parse(init.body) : null });
    return new Response(JSON.stringify(comparison.body), { status: comparison.status ?? 200 });
  }) as typeof fetch;
  return asked;
}

test("GitHub compares a branch with its base without a clone", async (t) => {
  const asked = fakeGitHub(t, {
    body: {
      ahead_by: 2,
      behind_by: 1,
      html_url: "https://github.com/acme/app/compare/main...ws/checkout",
      commits: [
        { sha: "aaa", commit: { message: "First\n\nbody" } },
        { sha: "bbb", commit: { message: "Second" } },
      ],
      files: [
        { filename: "src/a.ts", status: "modified", additions: 2, deletions: 1, changes: 3, patch: "@@ -1 +1,2 @@\n-a\n+b\n+c" },
        { filename: "docs/new.md", status: "added", additions: 1, deletions: 0, changes: 1, patch: "@@ -0,0 +1 @@\n+hello" },
        { filename: "src/moved.ts", previous_filename: "src/old.ts", status: "renamed", additions: 0, deletions: 0, changes: 0 },
        { filename: "logo.png", status: "added", additions: 0, deletions: 0, changes: 0 },
      ],
    },
  });

  const comparison = await github.compare(REMOTE, "main", "ws/checkout");
  assert.deepEqual(asked, ["https://api.github.com/repos/acme/app/compare/main...ws/checkout?per_page=100"]);
  assert.deepEqual(comparison, {
    aheadBy: 2,
    behindBy: 1,
    files: [
      { path: "src/a.ts", additions: 2, deletions: 1, status: "modified" },
      { path: "docs/new.md", additions: 1, deletions: 0, status: "added" },
      { path: "src/moved.ts", additions: 0, deletions: 0, status: "renamed" },
      { path: "logo.png", additions: 0, deletions: 0, status: "added" },
    ],
    commits: [
      { sha: "bbb", subject: "Second" },
      { sha: "aaa", subject: "First" },
    ],
    patch: [
      "diff --git a/src/a.ts b/src/a.ts",
      "--- a/src/a.ts",
      "+++ b/src/a.ts",
      "@@ -1 +1,2 @@",
      "-a",
      "+b",
      "+c",
      "diff --git a/docs/new.md b/docs/new.md",
      "--- /dev/null",
      "+++ b/docs/new.md",
      "@@ -0,0 +1 @@",
      "+hello",
    ].join("\n"),
    truncated: false,
    url: "https://github.com/acme/app/compare/main...ws/checkout",
  });
});

test("a GitHub comparison is marked partial at the 300-file limit or when a patch was left out", async (t) => {
  const file = (index: number) => ({ filename: `f${index}.ts`, status: "modified", additions: 1, deletions: 0, changes: 1, patch: "@@ -1 +1 @@\n+x" });
  const asked = fakeGitHub(t, { body: { ahead_by: 1, files: Array.from({ length: 300 }, (_, index) => file(index)) } });
  const capped = await github.compare(REMOTE, "main", "ws/big");
  assert.equal(capped.truncated, true);
  assert.equal(capped.files.length, 300);
  assert.equal(capped.url, "https://github.com/acme/app/compare/main...ws/big");
  assert.equal(asked.length, 1);
});

test("a GitHub file too large to carry its patch makes the comparison partial", async (t) => {
  fakeGitHub(t, { body: { ahead_by: 1, files: [{ filename: "huge.json", status: "modified", additions: 9000, deletions: 0, changes: 9000 }] } });
  const comparison = await github.compare(REMOTE, "main", "ws/huge");
  assert.equal(comparison.truncated, true);
  assert.equal(comparison.patch, "");
  assert.deepEqual(comparison.files, [{ path: "huge.json", additions: 9000, deletions: 0, status: "modified" }]);
});

test("a merged GitHub pull request still lists its own files", async (t) => {
  const asked = fakeGitHub(t, {
    body: [
      { filename: "src/a.ts", status: "modified", additions: 2, deletions: 1, changes: 3, patch: "@@ -1 +1,2 @@\n-a\n+b\n+c" },
      { filename: "logo.png", status: "added", additions: 0, deletions: 0, changes: 0 },
    ],
  });
  const comparison = await github.changeRequestDiff(REMOTE, 7);
  assert.deepEqual(asked, ["https://api.github.com/repos/acme/app/pulls/7/files?per_page=100&page=1"]);
  assert.equal(comparison.aheadBy, 0);
  assert.deepEqual(comparison.files, [
    { path: "src/a.ts", additions: 2, deletions: 1, status: "modified" },
    { path: "logo.png", additions: 0, deletions: 0, status: "added" },
  ]);
  assert.match(comparison.patch, /\+b/);
  assert.equal(comparison.truncated, false);
  assert.equal(comparison.url, "https://github.com/acme/app/pull/7");
});

test("a branch GitHub does not have is an error that names both refs", async (t) => {
  fakeGitHub(t, { status: 404, body: { message: "Not Found" } });
  await assert.rejects(github.compare(REMOTE, "main", "ws/missing"), /GitHub could not compare main with ws\/missing: Not Found/);
});

test("a refused git credential writes the project's reconnect state and names the account and scope", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug) values ('p1', 'P', 'p')`);
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, config, status)
     values ('int_1', 'p1', 'github', 'web', $1::jsonb, '{}'::jsonb)`,
    [JSON.stringify({ owner: "acme", repo: "app", oauthLogin: "octo", oauthScopes: ["read:user"] })],
  );

  const message = await github.gitAuthFailure({
    db,
    projectId: "p1",
    remoteUrl: "https://user:ghp_secret@github.com/acme/app.git",
    error: "fatal: Authentication failed",
  });
  assert.match(message ?? "", /GitHub account octo/);
  assert.match(message ?? "", /"repo" and "workflow" scopes/);
  assert.doesNotMatch(message ?? "", /ghp_|user:/);
  const row = await db.one<Record<string, any>>(`select status from project_integrations where id = 'int_1'`);
  assert.equal(row?.status.auth, "needs_reauth");
  assert.equal(row?.status.authMessage, message);
});

test("GitHub closes a superseded pull request with a comment saying why", async (t) => {
  const sent: SentRequest[] = [];
  fakeGitHub(t, { body: { number: 7, html_url: "https://github.com/acme/app/pull/7", state: "closed", merged: false } }, sent);

  const closed = await github.closeChangeRequest({ repo: { slug: "acme/app", remoteUrl: REMOTE }, number: 7, comment: "Superseded." });

  assert.deepEqual(
    sent.map(({ url, method, body }) => [method, url, body]),
    [
      ["POST", "https://api.github.com/repos/acme/app/issues/7/comments", { body: "Superseded." }],
      ["PATCH", "https://api.github.com/repos/acme/app/pulls/7", { state: "closed" }],
      ["GET", "https://api.github.com/repos/acme/app/pulls/7", null],
    ],
  );
  assert.equal(closed.state, "closed");
  assert.equal(closed.merged, false);
});

test("GitHub names its reason when it refuses to close a pull request", async (t) => {
  fakeGitHub(t, { status: 403, body: { message: "Resource not accessible by integration" } });
  await assert.rejects(
    github.closeChangeRequest({ repo: { slug: "acme/app", remoteUrl: REMOTE }, number: 7 }),
    /GitHub refused to close pull request #7: Resource not accessible by integration/,
  );
});
