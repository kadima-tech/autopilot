import { Readable } from "node:stream";
import type { FastifyInstance } from "fastify";
import type { Db } from "../../apps/api/src/db";
import { activeRunRefusal, countActiveRuns } from "../../apps/api/src/domain/app-update";
import {
  AUTOPILOT_REPOSITORY,
  createGithubClient,
  isGithubAuthError,
  parseGithubConfig,
  redactGithubSecrets,
  type GithubFetchLike,
} from "./github";

/**
 * The native app's dev builds: every main commit's macOS bundle, published by
 * `.github/workflows/native-dev.yml` as a `dev-<build>` prerelease of the
 * Autopilot repository. The repository is private, so the app asks the
 * control plane, which reads releases and streams the bundle with the GitHub
 * credential it already holds (the same one bug reports are filed with).
 */

export const DEV_TAG_PREFIX = "dev-";
/**
 * The release notes carry the build's facts as JSON after this marker, written
 * by `scripts/native-release.mjs`; that script is the other end of this format.
 */
export const DEV_BUILD_MARKER = "<!-- autopilot:dev-build ";

export interface DevBuildAsset {
  id: number;
  name: string;
  size: number;
}

export interface DevBuild {
  tag: string;
  version: string;
  build: number;
  commit: string;
  publishedAt: string;
  url: string;
  sha256: string;
  asset: DevBuildAsset;
}

export interface DevBuildAnswer {
  release: DevBuild | null;
  /** Active runs now; the app does not install while there are any. */
  activeRuns: number;
  /** The stack updater's refusal while runs are active, or null. */
  blockedReason: string | null;
}

export interface AppReleaseDeps {
  fetch: GithubFetchLike;
  /** Streams an asset's bytes; a real `fetch` (it follows GitHub's redirect to storage). */
  download: (url: string, init: { headers: Record<string, string> }) => Promise<Response>;
  resolveToken: () => Promise<string | null>;
  repository?: string;
  apiBaseUrl?: string;
}

export function appReleaseOptionsFromEnv(env: NodeJS.ProcessEnv = process.env): { repository: string } {
  return { repository: (env.AUTOPILOT_APP_RELEASE_REPO ?? "").trim() || AUTOPILOT_REPOSITORY };
}

const SHA256 = /^[0-9a-f]{64}$/;

/** A release's dev build, or null when it is not one this app can install. */
export function parseDevBuild(release: any): DevBuild | null {
  const tag = String(release?.tag_name ?? "");
  if (!release?.prerelease || release?.draft || !tag.startsWith(DEV_TAG_PREFIX)) return null;
  const body = String(release?.body ?? "");
  const start = body.indexOf(DEV_BUILD_MARKER);
  if (start < 0) return null;
  const end = body.indexOf("-->", start);
  if (end < 0) return null;
  let facts: any;
  try {
    facts = JSON.parse(body.slice(start + DEV_BUILD_MARKER.length, end));
  } catch {
    return null;
  }
  const build = Number(facts?.build);
  const sha256 = String(facts?.sha256 ?? "").toLowerCase();
  const assetName = String(facts?.asset ?? "");
  if (!Number.isInteger(build) || build <= 0 || !SHA256.test(sha256) || !assetName) return null;
  const asset = Array.isArray(release?.assets)
    ? release.assets.find((candidate: any) => candidate?.name === assetName)
    : null;
  if (!asset || !Number.isInteger(asset.id)) return null;
  return {
    tag,
    version: String(facts?.version ?? ""),
    build,
    commit: String(facts?.commit ?? ""),
    publishedAt: String(release?.published_at ?? release?.created_at ?? ""),
    url: String(release?.html_url ?? ""),
    sha256,
    asset: { id: asset.id, name: assetName, size: Number(asset.size ?? 0) },
  };
}

/** The highest-numbered dev build among `releases`. */
export function newestDevBuild(releases: readonly unknown[]): DevBuild | null {
  let newest: DevBuild | null = null;
  for (const release of releases) {
    const build = parseDevBuild(release);
    if (build && (!newest || build.build > newest.build)) newest = build;
  }
  return newest;
}

async function config(deps: AppReleaseDeps) {
  const token = await deps.resolveToken();
  if (!token) {
    throw new Error(
      "The control plane has no GitHub credential to read Autopilot's dev builds. Set GITHUB_TOKEN (or GH_TOKEN) for the API process, or run `gh auth login`.",
    );
  }
  const repository = deps.repository ?? AUTOPILOT_REPOSITORY;
  return parseGithubConfig({ repository, token, apiBaseUrl: deps.apiBaseUrl }, {});
}

export async function latestDevBuild(db: Db, deps: AppReleaseDeps): Promise<DevBuildAnswer> {
  const github = await config(deps);
  const client = createGithubClient(github, deps.fetch);
  // Newest first; a page of 30 always reaches past the dev builds the
  // workflow keeps.
  const releases = await client.request<unknown[]>(`/repos/${github.owner}/${github.repo}/releases?per_page=30`);
  const activeRuns = await countActiveRuns(db);
  return {
    release: newestDevBuild(Array.isArray(releases) ? releases : []),
    activeRuns,
    blockedReason: activeRunRefusal(activeRuns),
  };
}

function failure(err: unknown, repository: string): string {
  return isGithubAuthError(err)
    ? `GitHub rejected the control plane's credential for ${repository}. Check that GITHUB_TOKEN (or \`gh auth\`) can read its releases.`
    : redactGithubSecrets(err instanceof Error ? err.message : String(err));
}

export function registerAppReleaseRoutes(app: FastifyInstance, db: Db, deps: AppReleaseDeps) {
  const repository = deps.repository ?? AUTOPILOT_REPOSITORY;

  app.get("/api/app-releases/dev", async (_req, reply) => {
    try {
      return await latestDevBuild(db, deps);
    } catch (err) {
      return reply.code(502).send({ ok: false, error: failure(err, repository) });
    }
  });

  app.get("/api/app-releases/assets/:id", async (req, reply) => {
    const id = String((req.params as { id?: string }).id ?? "");
    if (!/^\d+$/.test(id)) return reply.code(400).send({ ok: false, error: "An asset id is a number" });
    try {
      const github = await config(deps);
      const base = github.apiBaseUrl.replace(/\/+$/, "");
      const response = await deps.download(`${base}/repos/${github.owner}/${github.repo}/releases/assets/${id}`, {
        headers: {
          accept: "application/octet-stream",
          "x-github-api-version": "2022-11-28",
          authorization: `Bearer ${github.token}`,
        },
      });
      if (!response.ok || !response.body) {
        const detail = redactGithubSecrets((await response.text().catch(() => "")).slice(0, 300));
        return reply
          .code(502)
          .send({ ok: false, error: `GitHub answered ${response.status} for the build download${detail ? `: ${detail}` : ""}` });
      }
      const length = response.headers.get("content-length");
      if (length) reply.header("content-length", length);
      reply.header("content-type", "application/octet-stream");
      return reply.send(Readable.fromWeb(response.body as any));
    } catch (err) {
      return reply.code(502).send({ ok: false, error: failure(err, repository) });
    }
  });
}
