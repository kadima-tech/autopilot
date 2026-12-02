import assert from "node:assert/strict";
import test from "node:test";
import { githubDeploymentState, githubDeployments } from "./deployments";

function fakeGitHub(t: { after(fn: () => void): void }, answer: (path: string, accept: string) => { status?: number; body: unknown }) {
  const real = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = real;
  });
  globalThis.fetch = (async (url: string, init?: RequestInit) => {
    const accept = String((init?.headers as Record<string, string> | undefined)?.accept ?? "");
    const reply = answer(String(url).replace("https://api.github.com", ""), accept);
    return new Response(typeof reply.body === "string" ? reply.body : JSON.stringify(reply.body), { status: reply.status ?? 200 });
  }) as typeof fetch;
}

test("deployment statuses map to the shared record states", () => {
  assert.equal(githubDeploymentState("success"), "success");
  assert.equal(githubDeploymentState("error"), "failure");
  assert.equal(githubDeploymentState("in_progress"), "pending");
  assert.equal(githubDeploymentState(undefined), "pending");
});

test("GitHub signals gather deployments, workflows, tags, releases and hosting config", async (t) => {
  fakeGitHub(t, (path) => {
    if (path.startsWith("/repos/acme/app/branches")) return { body: [{ name: "main" }, { name: "staging" }] };
    if (path === "/repos/acme/app/environments") return { body: { environments: [{ name: "production" }] } };
    if (path.startsWith("/repos/acme/app/deployments/1/statuses")) return { body: [{ state: "success", environment_url: "https://app.test" }] };
    if (path.startsWith("/repos/acme/app/deployments")) {
      return { body: [{ id: 1, sha: "abc", ref: "main", environment: "production", created_at: "2026-11-10T10:00:00Z" }] };
    }
    if (path.startsWith("/repos/acme/app/tags")) return { body: [{ name: "v1.0.0", commit: { sha: "abc" } }] };
    if (path.startsWith("/repos/acme/app/commits/")) return { body: { commit: { committer: { date: "2026-11-09T00:00:00Z" } } } };
    if (path.startsWith("/repos/acme/app/releases")) return { body: [{ tag_name: "v1.0.0", published_at: "2026-11-09T01:00:00Z" }] };
    if (path === "/repos/acme/app/contents/.github/workflows") {
      return { body: [{ name: "deploy.yml", path: ".github/workflows/deploy.yml", type: "file" }] };
    }
    if (path === "/repos/acme/app/contents/.github/workflows/deploy.yml") return { body: "name: Deploy\n" };
    if (path === "/repos/acme/app/contents") return { body: [{ name: "fly.toml", type: "file" }, { name: "README.md", type: "file" }] };
    return { status: 404, body: {} };
  });
  const signals = await githubDeployments(async () => "token").signals("acme/app", "main");
  assert.deepEqual(signals.branches, ["main", "staging"]);
  assert.deepEqual(signals.environments, ["production"]);
  assert.equal(signals.deployments[0]?.state, "success");
  assert.equal(signals.deployments[0]?.url, "https://app.test");
  assert.equal(signals.workflows[0]?.content, "name: Deploy\n");
  assert.equal(signals.tags[0]?.date, "2026-11-09T00:00:00Z");
  assert.equal(signals.releases[0]?.tag, "v1.0.0");
  assert.deepEqual(signals.configFiles, ["fly.toml"]);
});

test("a repository with no deployments reads as empty, and no connection says so", async (t) => {
  fakeGitHub(t, () => ({ status: 404, body: {} }));
  const empty = await githubDeployments(async () => "token").signals("acme/app", "main");
  assert.deepEqual(empty.deployments, []);
  assert.deepEqual(empty.workflows, []);
  await assert.rejects(() => githubDeployments(async () => null).deployments("acme/app", null), /not connected/);
});
