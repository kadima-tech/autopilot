import type { GithubFetchLike } from "./github";

/**
 * The private store for bug report screenshots.
 *
 * Issues on the Autopilot repository are public, so a screenshot must not live
 * in it (it used to be committed to a branch there). The bug reporter submits
 * it to the store, an endpoint in autopilot-web backed by a private bucket.
 * Submitting is open; reading needs the store's read key, which maintainers
 * and their workers hold through the project vault. The issue links the
 * stored copy, and work started from the issue downloads it with that key
 * (`bugReportStoreImageRequest`).
 *
 * The wire contract is in docs/bug-report-store.md:
 *   POST {base}/v1/bug-reports/screenshots   {repository, title, reportedAt, image}  → 201 {id, url}
 *   GET  {base}/v1/bug-reports/screenshots/{id}   Authorization: Bearer <read key>  → the image
 */

export const BUG_REPORT_STORE_PATH = "/v1/bug-reports/screenshots";

export interface BugReportStore {
  /** The store's base URL (`AUTOPILOT_BUG_REPORT_STORE_URL`), without a trailing slash. */
  url: string | null;
  /** The read key (`AUTOPILOT_BUG_REPORT_READ_KEY`); only reading needs it. */
  readKey: string | null;
}

/** The store from the environment. An `http:` URL is accepted only for a loopback host. */
export function bugReportStoreFromEnv(env: NodeJS.ProcessEnv = process.env): BugReportStore {
  const raw = (env.AUTOPILOT_BUG_REPORT_STORE_URL ?? "").trim().replace(/\/+$/, "");
  const readKey = (env.AUTOPILOT_BUG_REPORT_READ_KEY ?? "").trim() || null;
  return { url: raw && storeOrigin(raw) ? raw : null, readKey };
}

function isLoopback(host: string): boolean {
  return host === "localhost" || host === "127.0.0.1" || host === "[::1]";
}

/** The origin of an acceptable store URL, else null. */
function storeOrigin(raw: string): string | null {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }
  if (url.protocol === "https:" || (url.protocol === "http:" && isLoopback(url.hostname))) return url.origin;
  return null;
}

/** A URL the store answered with is used only when it is a screenshot under the store's own base URL. */
function isStoreScreenshotUrl(raw: string, base: string): boolean {
  const origin = storeOrigin(base);
  if (!origin) return false;
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return false;
  }
  const prefix = `${new URL(base).pathname.replace(/\/+$/, "")}${BUG_REPORT_STORE_PATH}/`;
  return url.origin === origin && url.pathname.startsWith(prefix) && url.pathname.length > prefix.length;
}

export class BugReportStoreError extends Error {}

/** Submit one screenshot; returns the id and the URL that reads it back with the read key. */
export async function submitBugReportScreenshot(
  fetch: GithubFetchLike,
  store: BugReportStore,
  input: { repository: string; title: string; reportedAt: string; image: string },
): Promise<{ id: string; url: string }> {
  if (!store.url) {
    throw new BugReportStoreError("no private screenshot store is configured (AUTOPILOT_BUG_REPORT_STORE_URL)");
  }
  const response = await fetch(`${store.url}${BUG_REPORT_STORE_PATH}`, {
    method: "POST",
    headers: { "content-type": "application/json", accept: "application/json" },
    body: JSON.stringify(input),
  });
  if (!response.ok) {
    const detail = String(((await response.json().catch(() => null)) as { error?: unknown } | null)?.error ?? "").slice(0, 300);
    throw new BugReportStoreError(`the screenshot store answered HTTP ${response.status}${detail ? `: ${detail}` : ""}`);
  }
  const json = (await response.json().catch(() => null)) as { id?: unknown; url?: unknown } | null;
  const id = typeof json?.id === "string" ? json.id.trim() : "";
  const url = typeof json?.url === "string" ? json.url.trim() : "";
  if (!id || !isStoreScreenshotUrl(url, store.url)) {
    throw new BugReportStoreError("the screenshot store answered without a screenshot id and URL under its own address");
  }
  return { id, url };
}

/**
 * How to download a screenshot an issue links from the store: with the read
 * key, which is sent nowhere else. Null for any other URL, or without a key.
 */
export function bugReportStoreImageRequest(
  rawUrl: string,
  store: BugReportStore,
): { url: string; headers: Record<string, string> } | null {
  if (!store.url || !store.readKey || !isStoreScreenshotUrl(rawUrl, store.url)) return null;
  return { url: rawUrl, headers: { authorization: `Bearer ${store.readKey}`, accept: "image/*" } };
}
