/**
 * The developer portal stays true to the code: these tests fail when a
 * generated page is stale or a page names something the code no longer has.
 * `pnpm docs:check` prints the same problems; `pnpm docs:generate` fixes the
 * stale ones.
 */
import assert from "node:assert/strict";
import test from "node:test";
import { checkIdentifiers, checkManifestExamples, checkPaths, checkScripts, pathExists, repoPath } from "./checks";
import { generate, staleFiles } from "./generate";
import { fillRegions, regions } from "./markdown";
import { formatProblem } from "./problem";
import { readRoutes, routeShape } from "./routes";
import { fieldRows } from "./schema";
import { existsSync } from "node:fs";
import { abs } from "./repo";

const generation = generate();

function problemsOf(check: string): string[] {
  return generation.problems.filter((problem) => problem.check === check).map(formatProblem);
}

test("generated reference pages and regions match the code (run `pnpm docs:generate`)", () => {
  assert.deepEqual(staleFiles(generation), []);
});

for (const check of ["openapi", "components", "portal", "regions", "paths", "identifiers", "scripts", "manifests"]) {
  test(`docs check: ${check}`, () => {
    assert.deepEqual(problemsOf(check), []);
  });
}

test("every problem belongs to a check that is tested", () => {
  assert.deepEqual(generation.problems.filter((problem) => !problem.check).map(formatProblem), []);
});

test("the route reader finds the server's routes, the plugins' and the worker socket", () => {
  const { routes } = readRoutes();
  const find = (method: string, path: string) => routes.find((route) => route.method === method && route.path === path);
  assert.ok(find("POST", "/api/commands")?.rust, "POST /api/commands is served by Rust");
  assert.equal(find("POST", "/api/commands")?.typescript, null, "and by nothing in TypeScript");
  assert.equal(find("GET", "/api/worker")?.kind, "websocket");
  assert.ok(find("POST", "/api/agent/tools/call/:key"), "the plugin tool route is found");
  assert.ok(find("GET", "/api/integrations/github/oauth/status")?.typescript, "a built-in plugin's Fastify route is found");
  assert.ok(find("GET", "/api/canvas/:project_id")?.rust, "a native plugin's route is the server's own");
  assert.equal(find("GET", "/api/health")?.operator, false);
  assert.equal(find("GET", "/api/projects")?.operator, true);
});

test("route shapes match TypeScript and axum parameters", () => {
  assert.equal(routeShape("/api/tools/:id/grants/:grantId"), routeShape("/api/tools/{id}/grants/{grant_id}"));
});

test("paths: a missing file, a missing link and a renamed folder are caught", () => {
  const page = "docs/portal/example.md";
  const problems = checkPaths(
    page,
    [
      "The server is `apps/server/src/proxy.rs`, and `apps/server/src/missing.rs` is not.",
      "Globs and braces resolve: `plugins/harness-*`, `apps/native/plugins/{linear,github}`.",
      "Not paths: `tools/list`, `src/proxy.rs`, `<support folder>/plugins/approved.json`.",
      "[ok](../server.md) and [broken](../nowhere.md) and [web](https://example.com).",
    ].join("\n"),
  );
  assert.deepEqual(
    problems.map((problem) => problem.line),
    [1, 4],
  );
  assert.equal(repoPath("apps/api/src/routes.ts:120"), "apps/api/src/routes.ts");
  assert.ok(pathExists("plugins/harness-*"));
  assert.ok(!pathExists("plugins/harness-nope-*"));
});

test("identifiers: a renamed constant or environment variable is caught", () => {
  const page = "docs/portal/example.md";
  const markdown = [
    "`MCP_SCOPES` and `resolveLayout()` and `HarnessView.found` exist; `TOTALLY_MADE_UP_SETTING` does not.",
    "Plain words such as `kind`, `Delegate` and `main` are not checked.",
    "```sh",
    "PORT=3055 DATA_DIR=.data-preview/x pnpm dev",
    "NOT_A_REAL_VARIABLE=1 pnpm dev",
    "```",
    "<!-- docs-check: external github_repos -->`github_repos` is declared external.",
  ].join("\n");
  assert.deepEqual(
    checkIdentifiers(page, markdown).map((problem) => [problem.line, problem.message.split("`")[1]]),
    [
      [1, "TOTALLY_MADE_UP_SETTING"],
      [5, "NOT_A_REAL_VARIABLE"],
    ],
  );
});

test("scripts: a removed root or package script is caught", () => {
  const markdown = [
    "Run `pnpm dev`, `pnpm docs:check` and `pnpm --filter @autopilot/contracts fixtures`.",
    "```sh",
    "pnpm install",
    "pnpm no-such-script",
    "pnpm --filter @autopilot/contracts no-such-script",
    "```",
  ].join("\n");
  assert.deepEqual(
    checkScripts("docs/portal/example.md", markdown).map((problem) => problem.line),
    [4, 5],
  );
});

test("manifests: an example manifest the control plane would refuse is caught", () => {
  const good = { manifestVersion: 1, id: "acme.ok", name: "Ok", version: "1", source: { kind: "path", path: "." } };
  const newer = { ...good, manifestVersion: 99 };
  const worker = { ...good, worker: { entry: "w.mjs", api: 1 } };
  const markdown = [good, newer, worker].map((manifest) => "```json\n" + JSON.stringify(manifest) + "\n```").join("\n");
  const problems = checkManifestExamples("docs/portal/example.md", markdown);
  assert.equal(problems.length, 2);
  assert.match(problems[0]!.message, /manifest version 99/);
  assert.match(problems[1]!.message, /worker:execute/);
});

test("generated regions are replaced in place and keep their markers", () => {
  const page = "Before\n<!-- generated:routes /api/mcp -->\nold\n<!-- /generated:routes -->\nAfter\n";
  assert.deepEqual(regions(page), [{ name: "routes", argument: "/api/mcp" }]);
  assert.equal(
    fillRegions(page, ({ argument }) => `new ${argument}`),
    "Before\n<!-- generated:routes /api/mcp -->\nnew /api/mcp\n<!-- /generated:routes -->\nAfter\n",
  );
});

test("field rows flatten nested objects and state limits in words", () => {
  const rows = fieldRows({
    type: "object",
    required: ["name"],
    properties: {
      name: { type: "string", minLength: 1, maxLength: 120 },
      repository: { type: "object", required: ["remoteUrl"], properties: { remoteUrl: { type: "string", minLength: 1 } } },
    },
  });
  assert.deepEqual(
    rows.map((row) => [row.name, row.required, row.description]),
    [
      ["name", true, "1–120 characters."],
      ["repository", false, ""],
      ["repository.remoteUrl", true, "Not empty."],
    ],
  );
});

test("every API area has a contract test holding it to the running API", () => {
  const areas = [...new Set(generation.files.has("docs/portal/reference/openapi.json") ? JSON.parse(generation.files.get("docs/portal/reference/openapi.json")!).tags.map((tag: { "x-area": string }) => tag["x-area"]) : [])];
  assert.ok(areas.length > 10);
  const missing = areas.filter((area) => !existsSync(abs(`tools/dev-portal/src/contract/${area}.test.ts`)));
  assert.deepEqual(missing, [], "add src/contract/<area>.test.ts for each");
});
