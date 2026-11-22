import assert from "node:assert/strict";
import test from "node:test";
import Fastify from "fastify";
import type { Db } from "../../apps/api/src/db";
import { activeRunRefusal } from "../../apps/api/src/domain/app-update";
import {
  DEV_BUILD_MARKER,
  appReleaseOptionsFromEnv,
  newestDevBuild,
  parseDevBuild,
  registerAppReleaseRoutes,
  type AppReleaseDeps,
} from "./app-releases";
import type { GithubFetchLike } from "./github";

const SHA = "a".repeat(64);

function release(build: number, overrides: Record<string, unknown> = {}) {
  const asset = `Autopilot-0.1.${build}-macos-arm64.zip`;
  return {
    tag_name: `dev-${build}`,
    prerelease: true,
    draft: false,
    html_url: `https://github.com/kadima-tech/autopilot/releases/tag/dev-${build}`,
    published_at: "2026-11-22T10:00:00Z",
    body: `Dev build.\n\n${DEV_BUILD_MARKER}${JSON.stringify({ version: `0.1.${build}`, build, commit: `c${build}`, asset, sha256: SHA })} -->`,
    assets: [{ id: 1000 + build, name: asset, size: 1234 }],
    ...overrides,
  };
}

function fakeDb(activeRuns: number): Db {
  return { one: async () => ({ n: activeRuns }) } as unknown as Db;
}

function deps(releases: unknown[], overrides: Partial<AppReleaseDeps> = {}): AppReleaseDeps & { calls: string[] } {
  const calls: string[] = [];
  const fetch: GithubFetchLike = async (url) => {
    calls.push(url);
    return { ok: true, status: 200, json: async () => releases, text: async () => JSON.stringify(releases) };
  };
  return {
    fetch,
    download: async (url) => {
      calls.push(url);
      return new Response("zip-bytes", { status: 200, headers: { "content-length": "9" } });
    },
    resolveToken: async () => "ghp_test",
    calls,
    ...overrides,
  };
}

test("a dev build is a prerelease with the marker, a checksum and its asset", () => {
  assert.equal(parseDevBuild(release(3))?.build, 3);
  assert.equal(parseDevBuild(release(3))?.asset.id, 1003);
  assert.equal(parseDevBuild(release(3, { prerelease: false })), null, "a stable release is not a dev build");
  assert.equal(parseDevBuild(release(3, { draft: true })), null);
  assert.equal(parseDevBuild(release(3, { tag_name: "v1.0.0" })), null);
  assert.equal(parseDevBuild(release(3, { body: "no marker" })), null);
  assert.equal(parseDevBuild(release(3, { assets: [] })), null, "the named asset must be attached");
  const badSha = release(3, { body: `${DEV_BUILD_MARKER}{"build":3,"asset":"x.zip","sha256":"nope"} -->` });
  assert.equal(parseDevBuild(badSha), null);
});

test("the newest dev build is the highest build number, not the first listed", () => {
  const newest = newestDevBuild([release(4), release(9), release(7), { tag_name: "v2", prerelease: false }]);
  assert.equal(newest?.build, 9);
  assert.equal(newest?.version, "0.1.9");
  assert.equal(newest?.commit, "c9");
  assert.equal(newestDevBuild([]), null);
});

test("GET /api/app-releases/dev answers the newest build and the active-run guard", async () => {
  const app = Fastify();
  const d = deps([release(5), release(6)]);
  registerAppReleaseRoutes(app, fakeDb(2), { ...d, repository: "acme/app" });
  const res = await app.inject({ method: "GET", url: "/api/app-releases/dev" });
  assert.equal(res.statusCode, 200);
  const body = res.json();
  assert.equal(body.release.build, 6);
  assert.equal(body.release.sha256, SHA);
  assert.equal(body.activeRuns, 2);
  assert.equal(body.blockedReason, activeRunRefusal(2));
  assert.match(d.calls[0] ?? "", /\/repos\/acme\/app\/releases\?per_page=30$/);
  await app.close();
});

test("without active runs nothing blocks the install", async () => {
  const app = Fastify();
  registerAppReleaseRoutes(app, fakeDb(0), deps([release(5)]));
  const body = (await app.inject({ method: "GET", url: "/api/app-releases/dev" })).json();
  assert.equal(body.activeRuns, 0);
  assert.equal(body.blockedReason, null);
  await app.close();
});

test("without a GitHub credential the check says why", async () => {
  const app = Fastify();
  registerAppReleaseRoutes(app, fakeDb(0), deps([], { resolveToken: async () => null }));
  const res = await app.inject({ method: "GET", url: "/api/app-releases/dev" });
  assert.equal(res.statusCode, 502);
  assert.match(res.json().error, /no GitHub credential/);
  await app.close();
});

test("an asset streams through the control plane with the credential", async () => {
  const app = Fastify();
  const seen: Array<{ url: string; headers: Record<string, string> }> = [];
  registerAppReleaseRoutes(
    app,
    fakeDb(0),
    deps([], {
      repository: "acme/app",
      download: async (url, init) => {
        seen.push({ url, headers: init.headers });
        return new Response("zip-bytes", { status: 200, headers: { "content-length": "9" } });
      },
    }),
  );
  const res = await app.inject({ method: "GET", url: "/api/app-releases/assets/1005" });
  assert.equal(res.statusCode, 200);
  assert.equal(res.body, "zip-bytes");
  assert.equal(res.headers["content-type"], "application/octet-stream");
  assert.equal(seen[0]?.url, "https://api.github.com/repos/acme/app/releases/assets/1005");
  assert.equal(seen[0]?.headers.accept, "application/octet-stream");
  assert.equal(seen[0]?.headers.authorization, "Bearer ghp_test");
  await app.close();
});

test("a failed asset download is a 502 with GitHub's status, and a bad id is refused", async () => {
  const app = Fastify();
  registerAppReleaseRoutes(
    app,
    fakeDb(0),
    deps([], { download: async () => new Response("Not Found", { status: 404 }) }),
  );
  const failed = await app.inject({ method: "GET", url: "/api/app-releases/assets/77" });
  assert.equal(failed.statusCode, 502);
  assert.match(failed.json().error, /404/);
  const bad = await app.inject({ method: "GET", url: "/api/app-releases/assets/..%2Fsecrets" });
  assert.equal(bad.statusCode, 400);
  await app.close();
});

test("the release repository defaults to Autopilot's own and can be overridden", () => {
  assert.equal(appReleaseOptionsFromEnv({}).repository, "kadima-tech/autopilot");
  assert.equal(appReleaseOptionsFromEnv({ AUTOPILOT_APP_RELEASE_REPO: " me/fork " }).repository, "me/fork");
});
