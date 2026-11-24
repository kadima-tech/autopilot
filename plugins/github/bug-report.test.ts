import assert from "node:assert/strict";
import test from "node:test";
import Fastify from "fastify";
import type { BugReportContext } from "@autopilot/contracts";
import { registerBugReportRoutes } from "./bug-report-routes";
import {
  BUG_REPORT_ASSET_BRANCH,
  BUG_REPORT_MARKER,
  bugReportOptionsFromEnv,
  buildBugReportBody,
  bugReportSymptom,
  type BugReportDeps,
} from "./bug-report";
import type { GithubFetchLike } from "./github";

const PNG = "data:image/png;base64," + Buffer.from("\x89PNG fake image bytes").toString("base64");

function context(overrides: Partial<BugReportContext> = {}): BugReportContext {
  return {
    reportedAt: "2026-11-11T10:00:00.000Z",
    view: { name: "workspace", label: "Engineering", route: "engineering/workstream/ws_1", url: "autopilot://engineering/workstream/ws_1" },
    selection: {
      projectFilter: "prj_1",
      project: { id: "prj_1", name: "Notes API" },
      workstream: { id: "ws_1", title: "Fix | pagination", status: "running", branch: "ap/fix-pagination" },
      projectTask: null,
    },
    app: { commit: "ca51f63abcdef0123456789", branch: "main", startedAt: "2026-11-11T09:00:00.000Z", shell: "tauri", desktopPlatform: "darwin" },
    runtime: {
      connection: "live",
      runtimesOnline: 1,
      runtimes: [{ name: "local", status: "online", activeRuns: 2, os: "darwin" }],
      harnesses: [{ id: "opencode", name: "OpenCode", status: "ready", version: "1.2.3" }],
      uiStall: null,
    },
    environment: {
      userAgent: "Mozilla/5.0 Test",
      platform: "MacIntel",
      language: "en-GB",
      viewport: "1440x900",
      pixelRatio: 2,
      timeZone: "Europe/London",
    },
    errors: [
      { at: "2026-11-11T09:59:00.000Z", kind: "error", message: "TypeError: x is undefined", stack: "at render (App.tsx:1)\n```nested```" },
    ],
    ...overrides,
  };
}

interface Call {
  method: string;
  path: string;
  body: any;
}

/** A fake GitHub keyed by "METHOD /path"; unknown routes 404 like the real API. */
function fakeGithub(routes: Record<string, (body: any) => { status?: number; json: unknown }>) {
  const calls: Call[] = [];
  const fetch: GithubFetchLike = async (input, init) => {
    const url = new URL(input);
    const method = init?.method ?? "GET";
    const body = init?.body ? JSON.parse(init.body) : undefined;
    calls.push({ method, path: url.pathname, body });
    const handler = routes[`${method} ${url.pathname}`];
    const result = handler ? handler(body) : { status: 404, json: { message: "Not Found" } };
    const status = result.status ?? 200;
    return { ok: status < 400, status, json: async () => result.json, text: async () => JSON.stringify(result.json) };
  };
  return { fetch, calls };
}

async function server(deps: BugReportDeps) {
  const app = Fastify({ bodyLimit: 24 * 1024 * 1024 });
  registerBugReportRoutes(app, deps);
  await app.ready();
  return app;
}

const REPO = "/repos/kadima-tech/autopilot";
const created = { json: { number: 42, html_url: "https://github.com/kadima-tech/autopilot/issues/42" } };

test("the body carries the marker, the description and the screen context", () => {
  const body = buildBugReportBody({ description: "Clicking **Run** does nothing.", context: context(), screenshotUrl: "https://img/x.png" });

  assert.ok(body.startsWith(BUG_REPORT_MARKER));
  assert.match(body, /### Description\n\nClicking \*\*Run\*\* does nothing\./);
  assert.match(body, /!\[Screenshot of the reported screen\]\(https:\/\/img\/x\.png\)/);
  assert.match(body, /\| \*\*View\*\* \| Engineering \(`workspace`\) \|/);
  assert.match(body, /Fix \\\| pagination \(`ws_1`\) · running/, "pipes in titles must not break the table");
  assert.match(body, /`ca51f63abcde` on `main`/);
  assert.match(body, /Tauri desktop app \(darwin\)/);
  assert.match(body, /local \(online, 2 active runs, darwin\)/);
  assert.match(body, /OpenCode 1\.2\.3 \(ready\)/);
  assert.match(body, /### Recent client errors \(1\)/);
  assert.match(body, /````text\n/, "a stack containing ``` needs a longer fence");
  assert.match(body, /Raw context \(JSON\)/);
  assert.match(body, /Filed from the Autopilot app/);
});

test("an empty description, no screenshot and no errors still read cleanly", () => {
  const body = buildBugReportBody({ description: "  ", context: context({ errors: [] }) });
  assert.match(body, /_No description provided\._/);
  assert.doesNotMatch(body, /### Screenshot/);
  assert.match(body, /_None recorded in this session\._/);
});

test("a report from the native app names its shell", () => {
  const base = context();
  const body = buildBugReportBody({ description: "x", context: { ...base, app: { ...base.app, shell: "native" } } });
  assert.match(body, /Native app \(GPUI\) \(darwin\)/);
});

test("the body stays under GitHub's limit when the context is huge", () => {
  const errors = Array.from({ length: 20 }, (_, i) => ({
    at: "2026-11-11T09:59:00.000Z",
    kind: "console.error" as const,
    message: "x".repeat(2000),
    stack: `${i}`.repeat(4000),
  }));
  const body = buildBugReportBody({ description: "y".repeat(20_000), context: context({ errors }) });
  assert.ok(body.length <= 65_536, `body is ${body.length} chars`);
  assert.match(body, /Filed from the Autopilot app/);
});

test("env options default to the Autopilot repository and no dry run", () => {
  assert.deepEqual(bugReportOptionsFromEnv({}), { repository: "kadima-tech/autopilot", dryRun: false });
  assert.deepEqual(bugReportOptionsFromEnv({ AUTOPILOT_BUG_REPORT_REPO: "acme/app", AUTOPILOT_BUG_REPORT_DRY_RUN: "1" }), {
    repository: "acme/app",
    dryRun: true,
  });
});

test("POST /api/bug-reports files a labelled issue with the screenshot on an orphan branch", async () => {
  const github = fakeGithub({
    [`GET ${REPO}/labels/bug`]: () => ({ json: { name: "bug" } }),
    [`POST ${REPO}/git/blobs`]: () => ({ json: { sha: "blob1" } }),
    [`POST ${REPO}/git/trees`]: () => ({ json: { sha: "tree1" } }),
    [`POST ${REPO}/git/commits`]: () => ({ json: { sha: "commit1" } }),
    [`POST ${REPO}/git/refs`]: () => ({ json: {} }),
    [`POST ${REPO}/issues`]: () => created,
  });
  const app = await server({ fetch: github.fetch, resolveToken: async () => "ghp_test", now: () => new Date("2026-11-11T10:00:00Z") });

  const res = await app.inject({
    method: "POST",
    url: "/api/bug-reports",
    payload: { title: "Run button is dead", description: "Nothing happens", context: context(), screenshot: PNG },
  });

  assert.equal(res.statusCode, 200, res.body);
  const json = res.json();
  assert.deepEqual(json.issue, { number: 42, url: "https://github.com/kadima-tech/autopilot/issues/42" });
  assert.deepEqual(json.warnings, []);
  assert.match(json.screenshotUrl, /^https:\/\/github\.com\/kadima-tech\/autopilot\/blob\/commit1\/screenshots\/2026-11-11\/.+\.png\?raw=true$/);

  const tree = github.calls.find((c) => c.path.endsWith("/git/trees"))!;
  assert.equal(tree.body.base_tree, undefined, "the first screenshot starts an orphan history");
  const commit = github.calls.find((c) => c.path.endsWith("/git/commits"))!;
  assert.deepEqual(commit.body.parents, []);
  const ref = github.calls.find((c) => c.path.endsWith("/git/refs"))!;
  assert.equal(ref.body.ref, `refs/heads/${BUG_REPORT_ASSET_BRANCH}`);

  const issue = github.calls.find((c) => c.method === "POST" && c.path === `${REPO}/issues`)!;
  assert.equal(issue.body.title, "Run button is dead");
  assert.deepEqual(issue.body.labels, ["bug"]);
  assert.ok(issue.body.body.includes(BUG_REPORT_MARKER));
  assert.ok(issue.body.body.includes(json.screenshotUrl));
  await app.close();
});

test("a later screenshot is committed on top of the existing asset branch", async () => {
  const github = fakeGithub({
    [`GET ${REPO}/labels/bug`]: () => ({ json: { name: "bug" } }),
    [`POST ${REPO}/git/blobs`]: () => ({ json: { sha: "blob2" } }),
    [`GET ${REPO}/git/ref/heads/${BUG_REPORT_ASSET_BRANCH}`]: () => ({ json: { object: { sha: "head1" } } }),
    [`GET ${REPO}/git/commits/head1`]: () => ({ json: { tree: { sha: "basetree" } } }),
    [`POST ${REPO}/git/trees`]: () => ({ json: { sha: "tree2" } }),
    [`POST ${REPO}/git/commits`]: () => ({ json: { sha: "commit2" } }),
    [`PATCH ${REPO}/git/refs/heads/${BUG_REPORT_ASSET_BRANCH}`]: () => ({ json: {} }),
    [`POST ${REPO}/issues`]: () => created,
  });
  const app = await server({ fetch: github.fetch, resolveToken: async () => "ghp_test" });
  const res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", context: context(), screenshot: PNG } });

  assert.equal(res.statusCode, 200, res.body);
  assert.equal(github.calls.find((c) => c.path.endsWith("/git/trees"))!.body.base_tree, "basetree");
  assert.deepEqual(github.calls.find((c) => c.path.endsWith("/git/commits"))!.body.parents, ["head1"]);
  assert.deepEqual(github.calls.find((c) => c.method === "PATCH")!.body, { sha: "commit2", force: false });
  await app.close();
});

test("a missing bug label is created; if that fails the issue is filed without it", async () => {
  const withLabel = fakeGithub({
    [`POST ${REPO}/labels`]: () => ({ status: 201, json: { name: "bug" } }),
    [`POST ${REPO}/issues`]: () => created,
  });
  let app = await server({ fetch: withLabel.fetch, resolveToken: async () => "t" });
  let res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", context: context() } });
  assert.equal(res.statusCode, 200, res.body);
  assert.equal(withLabel.calls.find((c) => c.path === `${REPO}/labels`)!.body.name, "bug");
  assert.deepEqual(withLabel.calls.find((c) => c.path === `${REPO}/issues`)!.body.labels, ["bug"]);
  await app.close();

  const noLabel = fakeGithub({
    [`POST ${REPO}/labels`]: () => ({ status: 403, json: { message: "Must have admin rights to Repository." } }),
    [`POST ${REPO}/issues`]: () => created,
  });
  app = await server({ fetch: noLabel.fetch, resolveToken: async () => "t" });
  res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", context: context() } });
  assert.equal(res.statusCode, 200, res.body);
  assert.equal(noLabel.calls.find((c) => c.path === `${REPO}/issues`)!.body.labels, undefined);
  assert.match(res.json().warnings[0], /label could not be applied/);
  await app.close();
});

test("a failed screenshot upload still files the issue and says so", async () => {
  const github = fakeGithub({
    [`GET ${REPO}/labels/bug`]: () => ({ json: { name: "bug" } }),
    [`POST ${REPO}/git/blobs`]: () => ({ status: 403, json: { message: "Resource not accessible by integration" } }),
    [`POST ${REPO}/issues`]: () => created,
  });
  const app = await server({ fetch: github.fetch, resolveToken: async () => "t" });
  const res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", context: context(), screenshot: PNG } });

  assert.equal(res.statusCode, 200, res.body);
  assert.equal(res.json().screenshotUrl, null);
  assert.match(res.json().warnings[0], /screenshot could not be uploaded/);
  assert.doesNotMatch(github.calls.find((c) => c.path === `${REPO}/issues`)!.body.body, /### Screenshot/);
  await app.close();
});

test("invalid input is a 400 and never reaches GitHub", async () => {
  const github = fakeGithub({});
  const app = await server({ fetch: github.fetch, resolveToken: async () => "t" });

  const noTitle = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "  ", context: context() } });
  assert.equal(noTitle.statusCode, 400);
  assert.match(noTitle.json().error, /title/i);

  const badShot = await app.inject({
    method: "POST",
    url: "/api/bug-reports",
    payload: { title: "t", context: context(), screenshot: "data:text/html;base64,PGgxPg==" },
  });
  assert.equal(badShot.statusCode, 400);

  const noContext = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t" } });
  assert.equal(noContext.statusCode, 400);
  assert.equal(github.calls.length, 0);
  await app.close();
});

test("GitHub failures and a missing credential come back as readable errors without secrets", async () => {
  const github = fakeGithub({
    [`GET ${REPO}/labels/bug`]: () => ({ json: { name: "bug" } }),
    [`POST ${REPO}/issues`]: () => ({ status: 422, json: { message: "Validation Failed for ghp_abcdefghijklmnop" } }),
  });
  let app = await server({ fetch: github.fetch, resolveToken: async () => "t" });
  let res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", context: context() } });
  assert.equal(res.statusCode, 502);
  assert.match(res.json().error, /Validation Failed/);
  assert.doesNotMatch(res.json().error, /ghp_/);
  await app.close();

  const unauthorized = fakeGithub({ [`GET ${REPO}/labels/bug`]: () => ({ json: {} }), [`POST ${REPO}/issues`]: () => ({ status: 401, json: { message: "Bad credentials" } }) });
  app = await server({ fetch: unauthorized.fetch, resolveToken: async () => "t", repository: "kadima-tech/autopilot" });
  res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", context: context() } });
  assert.equal(res.statusCode, 502);
  assert.match(res.json().error, /rejected the API's credential for kadima-tech\/autopilot/);
  await app.close();

  app = await server({ fetch: fakeGithub({}).fetch, resolveToken: async () => null });
  res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", context: context() } });
  assert.equal(res.statusCode, 502);
  assert.match(res.json().error, /GITHUB_TOKEN/);
  await app.close();
});

test("a dry run returns the body and makes no GitHub calls", async () => {
  const github = fakeGithub({});
  let resolved = false;
  const app = await server({
    fetch: github.fetch,
    resolveToken: async () => {
      resolved = true;
      return "t";
    },
    dryRun: true,
  });
  const res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", description: "d", context: context(), screenshot: PNG } });

  assert.equal(res.statusCode, 200, res.body);
  assert.equal(res.json().dryRun, true);
  assert.equal(res.json().issue, null);
  assert.ok(res.json().body.startsWith(BUG_REPORT_MARKER));
  assert.equal(github.calls.length, 0);
  assert.equal(resolved, false);
  await app.close();
});

const FAILING_CALL = {
  surface: "canvas",
  surfaceId: "pchat_1",
  callerKind: "canvas" as const,
  toolId: "autopilot.canvas.capture",
  command: "autopilot tool autopilot.canvas.capture '{}'",
  error: "No checkout of this project is recorded on ws_0123456789 at 2026-11-20T10:00:00.000Z",
};

test("the body names the computer the user was on and its runtime", () => {
  const body = buildBugReportBody({
    description: "x",
    context: context({
      computer: {
        name: "Sjaak's MacBook Pro",
        machineId: "mach_abc",
        host: "sjaak-mbp",
        runtime: { id: "rt_macbook", name: "Sjaak's MacBook Pro", status: "online" },
      },
    }),
  });
  assert.match(body, /\| \*\*Computer\*\* \| Sjaak's MacBook Pro · runtime `rt_macbook` · online · machine `mach_abc` · host `sjaak-mbp` \|/);

  const noRuntime = buildBugReportBody({
    description: "x",
    context: context({ computer: { name: "Laptop", machineId: null, host: null, runtime: null } }),
  });
  assert.match(noRuntime, /\| \*\*Computer\*\* \| Laptop · no runtime on this computer \|/);
  assert.match(buildBugReportBody({ description: "x", context: context() }), /\| \*\*Computer\*\* \| — \|/, "older clients send none");
});

test("a report from a failing call names surface, caller kind, tool and the full error", () => {
  const body = buildBugReportBody({ description: "x", context: context({ failingCall: FAILING_CALL }) });
  assert.match(body, /### Failing call/);
  assert.match(body, /\| \*\*Surface\*\* \| `canvas` \(`pchat_1`\) \|/);
  assert.match(body, /\| \*\*Caller\*\* \| Canvas turn \|/);
  assert.match(body, /\| \*\*Tool\*\* \| `autopilot\.canvas\.capture` \|/);
  assert.match(body, new RegExp(`\\| \\*\\*Symptom\\*\\* \\| \`${bugReportSymptom(FAILING_CALL)}\` \\|`));
  assert.ok(body.includes(FAILING_CALL.error), "the error is carried in full");
});

test("the symptom key ignores ids, times and numbers but not the tool or caller", () => {
  const key = bugReportSymptom(FAILING_CALL);
  assert.match(key, /^sym_[0-9a-f]{12}$/);
  assert.equal(
    bugReportSymptom({ ...FAILING_CALL, surfaceId: "pchat_2", error: "No checkout of this project is recorded on ws_fedcba9876 at 2026-11-23T08:00:00.000Z" }),
    key,
  );
  assert.notEqual(bugReportSymptom({ ...FAILING_CALL, toolId: "image.add" }), key);
  assert.notEqual(bugReportSymptom({ ...FAILING_CALL, callerKind: "pm" }), key);
});

test("a still-fails report links the earlier issues and their pull requests", async () => {
  const symptom = bugReportSymptom(FAILING_CALL);
  let query = "";
  const github = fakeGithub({
    [`GET /search/issues`]: () => ({ json: { items: [{ number: 583 }, { number: 573 }, { number: 590, pull_request: {} }] } }),
    [`GET ${REPO}/issues/573`]: () => ({ json: { number: 573, title: "Capture fails", state: "closed", html_url: "https://github.com/kadima-tech/autopilot/issues/573" } }),
    [`GET ${REPO}/issues/573/timeline`]: () => ({
      json: [
        { event: "labeled" },
        {
          event: "cross-referenced",
          source: { type: "issue", issue: { number: 580, title: "Fix capture", state: "closed", html_url: "https://github.com/kadima-tech/autopilot/pull/580", pull_request: { merged_at: "2026-11-21T00:00:00Z" } } },
        },
        { event: "cross-referenced", source: { type: "issue", issue: { number: 575, title: "Mention", state: "open", html_url: "x" } } },
      ],
    }),
    [`GET ${REPO}/issues/583`]: () => ({ json: { number: 583, title: "Capture still fails", state: "closed", html_url: "https://github.com/kadima-tech/autopilot/issues/583" } }),
    [`GET ${REPO}/issues/583/timeline`]: () => ({ json: [] }),
    [`GET ${REPO}/labels/bug`]: () => ({ json: { name: "bug" } }),
    [`POST ${REPO}/issues`]: () => ({ status: 201, ...created }),
  });
  const wrapped: GithubFetchLike = (input, init) => {
    if (input.includes("/search/issues")) query = new URL(input).searchParams.get("q") ?? "";
    return github.fetch(input, init);
  };
  const app = await server({ fetch: wrapped, resolveToken: async () => "t" });
  const res = await app.inject({
    method: "POST",
    url: "/api/bug-reports",
    payload: { title: "Capture still fails", context: context({ failingCall: FAILING_CALL }), earlierIssues: [573] },
  });

  assert.equal(res.statusCode, 200, res.body);
  assert.equal(query, `repo:kadima-tech/autopilot is:issue "${symptom}"`);
  const earlier = res.json().earlier;
  assert.deepEqual(
    earlier.map((e: any) => e.number),
    [573, 583],
    "named first, then found, each once; pull requests in the results are skipped",
  );
  assert.deepEqual(earlier[0].pullRequests, [
    { number: 580, url: "https://github.com/kadima-tech/autopilot/pull/580", title: "Fix capture", state: "merged" },
  ]);
  const filed = github.calls.find((c) => c.method === "POST" && c.path === `${REPO}/issues`)!.body.body as string;
  assert.match(filed, /### Earlier attempts/);
  assert.match(filed, /\[#573\]\(https:\/\/github\.com\/kadima-tech\/autopilot\/issues\/573\) Capture fails \(closed\)/);
  assert.match(filed, /Pull requests: \[#580\]\(https:\/\/github\.com\/kadima-tech\/autopilot\/pull\/580\) Fix capture \(merged\)/);
  assert.match(filed, /\[#583\][^\n]*\n  - Pull requests: none linked/);
  await app.close();
});

test("an earlier issue that cannot be read is still linked, with a warning", async () => {
  const github = fakeGithub({
    [`GET ${REPO}/labels/bug`]: () => ({ json: { name: "bug" } }),
    [`POST ${REPO}/issues`]: () => ({ status: 201, ...created }),
  });
  const app = await server({ fetch: github.fetch, resolveToken: async () => "t" });
  const res = await app.inject({ method: "POST", url: "/api/bug-reports", payload: { title: "t", context: context(), earlierIssues: [12] } });
  assert.equal(res.statusCode, 200, res.body);
  assert.deepEqual(res.json().earlier, [{ number: 12, url: "", title: "", state: "", pullRequests: [] }]);
  assert.match(res.json().warnings.join("\n"), /Issue #12 could not be read/);
  assert.equal(github.calls.some((c) => c.path === "/search/issues"), false, "no failing call, no search");
  await app.close();
});
