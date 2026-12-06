import assert from "node:assert/strict";
import test from "node:test";
import { gitlab, gitlabDraft, stripGitLabDraftPrefix } from "./forge";
import type { SentRequest } from "../../apps/plugin-host/src/plugins/testing";

test("GitLab draft state is read from the explicit flag or the title prefix", () => {
  assert.equal(gitlabDraft({ draft: true }), true);
  assert.equal(gitlabDraft({ work_in_progress: true }), true);
  assert.equal(gitlabDraft({ title: "Draft: Add notes" }), true);
  assert.equal(gitlabDraft({ title: "WIP: Add notes" }), true);
  assert.equal(gitlabDraft({ title: "[Draft] Add notes" }), true);
  assert.equal(gitlabDraft({ title: "Add notes" }), false);
  assert.equal(gitlabDraft({ title: "Drafting notes" }), false);
});

test("marking a GitLab merge request ready removes the draft marker from its title", () => {
  assert.equal(stripGitLabDraftPrefix("Draft: Add notes"), "Add notes");
  assert.equal(stripGitLabDraftPrefix("WIP: Add notes"), "Add notes");
  assert.equal(stripGitLabDraftPrefix("(draft) Add notes"), "Add notes");
  assert.equal(stripGitLabDraftPrefix("Add notes"), "Add notes");
});

/** GitLab answering one comparison; returns the URLs it was asked for, and records each request in `sent`. */
function fakeGitLab(t: { after(fn: () => void): void }, comparison: { status?: number; body: unknown }, sent: SentRequest[] = []) {
  const saved = { GITLAB_TOKEN: process.env.GITLAB_TOKEN, GITLAB_HOST: process.env.GITLAB_HOST };
  const realFetch = globalThis.fetch;
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    globalThis.fetch = realFetch;
  });
  process.env.GITLAB_TOKEN = "glpat_test";
  delete process.env.GITLAB_HOST;
  const asked: string[] = [];
  globalThis.fetch = (async (url: string, init?: { method?: string; body?: string; headers?: Record<string, string> }) => {
    assert.equal(init?.headers?.["private-token"], "glpat_test");
    asked.push(url);
    sent.push({ url, method: init?.method ?? "GET", body: init?.body ? JSON.parse(init.body) : null });
    return new Response(JSON.stringify(comparison.body), { status: comparison.status ?? 200 });
  }) as typeof fetch;
  return asked;
}

test("GitLab compares a branch with its base, counting lines from the hunks it returns", async (t) => {
  const asked = fakeGitLab(t, {
    body: {
      commits: [
        { id: "aaa", title: "First" },
        { id: "bbb", title: "Second" },
      ],
      diffs: [
        { old_path: "src/a.ts", new_path: "src/a.ts", diff: "@@ -1 +1,2 @@\n-a\n+b\n+c\n" },
        { old_path: "docs/new.md", new_path: "docs/new.md", new_file: true, diff: "@@ -0,0 +1 @@\n+hello\n" },
        { old_path: "gone.ts", new_path: "gone.ts", deleted_file: true, diff: "@@ -1 +0,0 @@\n-bye\n" },
      ],
      compare_timeout: false,
      web_url: "https://gitlab.com/acme/app/-/compare/main...ws/checkout",
    },
  });

  const comparison = await gitlab.compare("https://gitlab.com/acme/app.git", "main", "ws/checkout");
  assert.deepEqual(asked, ["https://gitlab.com/api/v4/projects/acme%2Fapp/repository/compare?from=main&to=ws%2Fcheckout"]);
  assert.deepEqual(comparison, {
    aheadBy: 2,
    files: [
      { path: "src/a.ts", additions: 2, deletions: 1, status: "modified" },
      { path: "docs/new.md", additions: 1, deletions: 0, status: "added" },
      { path: "gone.ts", additions: 0, deletions: 1, status: "removed" },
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
      "diff --git a/gone.ts b/gone.ts",
      "--- a/gone.ts",
      "+++ /dev/null",
      "@@ -1 +0,0 @@",
      "-bye",
    ].join("\n"),
    truncated: false,
    url: "https://gitlab.com/acme/app/-/compare/main...ws/checkout",
  });
});

test("a merged GitLab merge request still lists its own diff", async (t) => {
  const asked = fakeGitLab(t, {
    body: [
      { old_path: "src/a.ts", new_path: "src/a.ts", diff: "@@ -1 +1,2 @@\n-a\n+b\n+c\n" },
      { old_path: "logo.png", new_path: "logo.png", new_file: true, diff: "" },
    ],
  });
  const comparison = await gitlab.changeRequestDiff("https://gitlab.com/acme/app.git", 7);
  assert.deepEqual(asked, ["https://gitlab.com/api/v4/projects/acme%2Fapp/merge_requests/7/diffs?per_page=100&page=1"]);
  assert.equal(comparison.aheadBy, 0);
  assert.deepEqual(comparison.files, [
    { path: "src/a.ts", additions: 2, deletions: 1, status: "modified" },
    { path: "logo.png", additions: 0, deletions: 0, status: "added" },
  ]);
  assert.match(comparison.patch, /\+b/);
  assert.equal(comparison.url, "https://gitlab.com/acme/app/-/merge_requests/7");
});

test("a GitLab comparison that timed out or left a diff out is marked partial", async (t) => {
  fakeGitLab(t, { body: { commits: [{ id: "aaa", title: "Big" }], diffs: [{ old_path: "huge.json", new_path: "huge.json", diff: "", too_large: true }] } });
  const tooLarge = await gitlab.compare("https://gitlab.com/acme/app.git", "main", "ws/huge");
  assert.equal(tooLarge.truncated, true);
  assert.equal(tooLarge.url, "https://gitlab.com/acme/app/-/compare/main...ws/huge");

  fakeGitLab(t, { body: { commits: [], diffs: [], compare_timeout: true } });
  assert.equal((await gitlab.compare("https://gitlab.com/acme/app.git", "main", "ws/slow")).truncated, true);

  fakeGitLab(t, { status: 404, body: { message: "404 Not Found" } });
  await assert.rejects(gitlab.compare("https://gitlab.com/acme/app.git", "main", "ws/missing"), /GitLab could not compare main with ws\/missing: 404 Not Found/);
});

test("GitLab comments on a merge request without closing it", async (t) => {
  const sent: SentRequest[] = [];
  fakeGitLab(t, { body: { id: 1 } }, sent);

  await gitlab.commentOnChangeRequest({
    repo: { slug: "acme/app", remoteUrl: "git@gitlab.com:acme/app.git" },
    number: 7,
    body: "Please remove the FIXME.",
  });

  assert.deepEqual(
    sent.map(({ url, method, body }) => [method, url, body]),
    [["POST", "https://gitlab.com/api/v4/projects/acme%2Fapp/merge_requests/7/notes", { body: "Please remove the FIXME." }]],
  );
});

test("GitLab closes a superseded merge request with a note saying why", async (t) => {
  const sent: SentRequest[] = [];
  fakeGitLab(t, { body: { iid: 7, web_url: "https://gitlab.com/acme/app/-/merge_requests/7", state: "closed" } }, sent);

  const closed = await gitlab.closeChangeRequest({ repo: { slug: "acme/app", remoteUrl: "git@gitlab.com:acme/app.git" }, number: 7, comment: "Superseded." });

  const mr = "https://gitlab.com/api/v4/projects/acme%2Fapp/merge_requests/7";
  assert.deepEqual(
    sent.map(({ url, method, body }) => [method, url, body]),
    [
      ["POST", `${mr}/notes`, { body: "Superseded." }],
      ["PUT", mr, { state_event: "close" }],
      ["GET", mr, null],
    ],
  );
  assert.equal(closed.state, "closed");
  assert.equal(closed.merged, false);
});
