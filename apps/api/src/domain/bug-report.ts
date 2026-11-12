import { randomBytes } from "node:crypto";
import {
  BUG_REPORT_MAX_SCREENSHOT_BYTES,
  bugReportRequestSchema,
  type BugReportContext,
  type BugReportResult,
} from "@autopilot/contracts";
import {
  createGithubClient,
  GITHUB_API_URL,
  isGithubAuthError,
  parseGithubConfig,
  redactGithubSecrets,
  type GithubClient,
  type GithubFetchLike,
} from "./github";

export const BUG_REPORT_REPOSITORY = "kadima-tech/autopilot";
export const BUG_REPORT_ASSET_BRANCH = "bug-report-assets";
export const BUG_REPORT_LABEL = "bug";
export const BUG_REPORT_MARKER = "<!-- autopilot:bug-report v1 -->";

/** GitHub rejects issue bodies longer than 65,536 characters. */
const MAX_BODY_CHARS = 65_000;

export interface BugReportDeps {
  fetch: GithubFetchLike;
  resolveToken: () => Promise<string | null>;
  repository?: string;
  apiBaseUrl?: string;
  dryRun?: boolean;
  now?: () => Date;
}

export class BugReportInputError extends Error {}

export interface BugReportOptions {
  repository: string;
  dryRun: boolean;
}

export function bugReportOptionsFromEnv(env: NodeJS.ProcessEnv = process.env): BugReportOptions {
  const repository = (env.AUTOPILOT_BUG_REPORT_REPO ?? "").trim() || BUG_REPORT_REPOSITORY;
  const dryRun = /^(1|true|yes)$/i.test((env.AUTOPILOT_BUG_REPORT_DRY_RUN ?? "").trim());
  return { repository, dryRun };
}

/* ------------------------------------------------------------------ */
/* Markdown                                                            */
/* ------------------------------------------------------------------ */

function cell(value: string | null | undefined): string {
  const text = String(value ?? "").replace(/\s+/g, " ").trim();
  return text ? text.replace(/\|/g, "\\|") : "—";
}

function code(value: string | null | undefined): string {
  const text = String(value ?? "").replace(/\s+/g, " ").trim();
  if (!text) return "—";
  return "`" + text.replace(/`/g, "'").replace(/\|/g, "\\|") + "`";
}

/** A fence one backtick longer than any run inside the content, so the block can't be closed early. */
function fenced(content: string, lang = ""): string {
  const longest = Math.max(0, ...(content.match(/`+/g) ?? []).map((run) => run.length));
  const fence = "`".repeat(Math.max(3, longest + 1));
  return `${fence}${lang}\n${content}\n${fence}`;
}

function table(rows: Array<[string, string]>): string {
  return ["| | |", "|---|---|", ...rows.map(([key, value]) => `| **${key}** | ${value} |`)].join("\n");
}

function ref(name: string | undefined, id: string | undefined, extra?: string): string {
  if (!id) return "—";
  return `${cell(name)} (${code(id)})${extra ? ` · ${cell(extra)}` : ""}`;
}

const SHELL_LABEL: Record<BugReportContext["app"]["shell"], string> = {
  tauri: "Tauri desktop app",
  electron: "Electron desktop app",
  browser: "Browser",
  native: "Native app (GPUI)",
};

export function buildBugReportBody(input: {
  description: string;
  context: BugReportContext;
  screenshotUrl?: string | null;
}): string {
  const { context } = input;
  const { view, selection, app, runtime, environment, errors } = context;
  const parts: string[] = [BUG_REPORT_MARKER];

  parts.push("### Description", input.description.trim() || "_No description provided._");

  if (input.screenshotUrl) {
    parts.push("### Screenshot", `![Screenshot of the reported screen](${input.screenshotUrl})`);
  }

  parts.push(
    "### Where it happened",
    table([
      ["View", `${cell(view.label)} (${code(view.name)})`],
      ["Route", code(view.route)],
      ["Project", selection.project ? ref(selection.project.name, selection.project.id) : code(selection.projectFilter)],
      ["Workstream", selection.workstream ? ref(selection.workstream.title, selection.workstream.id, selection.workstream.status) : "—"],
      ["Branch", code(selection.workstream?.branch)],
      ["Planning task", selection.projectTask ? ref(selection.projectTask.title, selection.projectTask.id, selection.projectTask.status) : "—"],
      ["Reported at", code(context.reportedAt)],
    ]),
  );

  parts.push(
    "### App",
    table([
      ["Commit", app.commit ? `${code(app.commit.slice(0, 12))} on ${code(app.branch)}` : "unknown"],
      ["Started", code(app.startedAt)],
      ["Shell", `${SHELL_LABEL[app.shell]}${app.desktopPlatform ? ` (${cell(app.desktopPlatform)})` : ""}`],
    ]),
  );

  const runtimeLines = [
    `- Connection: ${code(runtime.connection)}`,
    `- Runtimes online: ${runtime.runtimesOnline}/${runtime.runtimes.length}` +
      (runtime.runtimes.length
        ? ` — ${runtime.runtimes
            .map((r) => `${cell(r.name)} (${cell(r.status)}, ${r.activeRuns} active run${r.activeRuns === 1 ? "" : "s"}${r.os ? `, ${cell(r.os)}` : ""})`)
            .join("; ")}`
        : ""),
    `- Harnesses: ${
      runtime.harnesses.length
        ? runtime.harnesses.map((h) => `${cell(h.name)}${h.version ? ` ${cell(h.version)}` : ""} (${cell(h.status)})`).join(", ")
        : "none detected"
    }`,
  ];
  if (runtime.uiStall) runtimeLines.push(`- Last UI stall: ${Math.round(runtime.uiStall.ms)}ms in ${code(runtime.uiStall.view)}`);
  parts.push("### Runtime", runtimeLines.join("\n"));

  parts.push(
    "### Environment",
    table([
      ["User agent", code(environment.userAgent)],
      ["Platform", cell(environment.platform)],
      ["Language", cell(environment.language)],
      ["Viewport", `${cell(environment.viewport)} @${environment.pixelRatio}x`],
      ["Time zone", cell(environment.timeZone)],
    ]),
  );

  if (errors.length) {
    const log = errors
      .map((e) => `[${e.at}] ${e.kind}: ${e.message}${e.stack ? `\n${e.stack.replace(/^/gm, "    ")}` : ""}`)
      .join("\n\n");
    parts.push(
      `### Recent client errors (${errors.length})`,
      `<details><summary>Show ${errors.length} error${errors.length === 1 ? "" : "s"}</summary>\n\n${fenced(log, "text")}\n\n</details>`,
    );
  } else {
    parts.push("### Recent client errors", "_None recorded in this session._");
  }

  const footer = "---\n_Filed from the Autopilot workbench bug reporter._";
  const head = parts.join("\n\n");
  let raw = JSON.stringify(context, null, 2);
  const room = MAX_BODY_CHARS - head.length - footer.length - 200;
  if (raw.length > room) raw = `${raw.slice(0, Math.max(0, room))}\n… (truncated)`;
  const rawBlock = `<details><summary>Raw context (JSON)</summary>\n\n${fenced(raw, "json")}\n\n</details>`;

  let body = [head, rawBlock, footer].join("\n\n");
  if (body.length > MAX_BODY_CHARS) body = `${body.slice(0, MAX_BODY_CHARS - footer.length - 20)}\n\n…\n\n${footer}`;
  return body;
}

/* ------------------------------------------------------------------ */
/* GitHub                                                              */
/* ------------------------------------------------------------------ */

function decodeScreenshot(dataUrl: string): { bytes: Buffer; extension: string } {
  const match = /^data:image\/(png|jpeg|webp);base64,(.+)$/.exec(dataUrl);
  if (!match) throw new BugReportInputError("The screenshot must be a PNG, JPEG or WebP data URL");
  const bytes = Buffer.from(match[2]!, "base64");
  if (bytes.length === 0) throw new BugReportInputError("The screenshot is empty");
  if (bytes.length > BUG_REPORT_MAX_SCREENSHOT_BYTES) {
    throw new BugReportInputError(
      `The screenshot is ${(bytes.length / 1024 / 1024).toFixed(1)} MB; the limit is ${BUG_REPORT_MAX_SCREENSHOT_BYTES / 1024 / 1024} MB`,
    );
  }
  return { bytes, extension: match[1] === "jpeg" ? "jpg" : match[1]! };
}

function webBase(apiBaseUrl: string): string {
  const base = apiBaseUrl.replace(/\/+$/, "");
  if (base === GITHUB_API_URL) return "https://github.com";
  return base.replace(/\/api\/v3$/, "");
}

function isNotFound(err: unknown): boolean {
  return err instanceof Error && /not found|HTTP 404/i.test(err.message);
}

/**
 * The issues API has no image upload, so the screenshot is committed to an
 * orphan branch in the same repository and linked by commit SHA. It inherits
 * the repository's visibility, which a (secret but public) gist would not.
 */
export async function uploadBugReportScreenshot(
  client: GithubClient,
  input: { owner: string; repo: string; webBase: string; dataUrl: string; now: Date },
): Promise<string> {
  const { bytes, extension } = decodeScreenshot(input.dataUrl);
  const repoPath = `/repos/${input.owner}/${input.repo}`;
  const day = input.now.toISOString().slice(0, 10);
  const stamp = input.now.toISOString().replace(/[:.]/g, "-");
  const filePath = `screenshots/${day}/${stamp}-${randomBytes(4).toString("hex")}.${extension}`;

  const blob = await client.request<{ sha: string }>(`${repoPath}/git/blobs`, {
    method: "POST",
    body: { content: bytes.toString("base64"), encoding: "base64" },
  });

  for (let attempt = 0; ; attempt += 1) {
    const head = await client
      .request<{ object?: { sha?: string } }>(`${repoPath}/git/ref/heads/${BUG_REPORT_ASSET_BRANCH}`)
      .then((ref) => ref.object?.sha ?? null)
      .catch((err) => {
        if (isNotFound(err)) return null;
        throw err;
      });
    const baseTree = head
      ? (await client.request<{ tree?: { sha?: string } }>(`${repoPath}/git/commits/${head}`)).tree?.sha
      : undefined;
    const tree = await client.request<{ sha: string }>(`${repoPath}/git/trees`, {
      method: "POST",
      body: {
        ...(baseTree ? { base_tree: baseTree } : {}),
        tree: [{ path: filePath, mode: "100644", type: "blob", sha: blob.sha }],
      },
    });
    const commit = await client.request<{ sha: string }>(`${repoPath}/git/commits`, {
      method: "POST",
      body: { message: `Add bug report screenshot ${filePath}`, tree: tree.sha, parents: head ? [head] : [] },
    });
    try {
      if (head) {
        await client.request(`${repoPath}/git/refs/heads/${BUG_REPORT_ASSET_BRANCH}`, {
          method: "PATCH",
          body: { sha: commit.sha, force: false },
        });
      } else {
        await client.request(`${repoPath}/git/refs`, {
          method: "POST",
          body: { ref: `refs/heads/${BUG_REPORT_ASSET_BRANCH}`, sha: commit.sha },
        });
      }
      return `${input.webBase}/${input.owner}/${input.repo}/blob/${commit.sha}/${filePath}?raw=true`;
    } catch (err) {
      // Another report moved the branch between our read and write; rebuild on the new head once.
      if (attempt >= 1) throw err;
    }
  }
}

/** Returns false when the label is missing and cannot be created (e.g. no write access to labels). */
async function ensureBugLabel(client: GithubClient, owner: string, repo: string): Promise<boolean> {
  try {
    await client.request(`/repos/${owner}/${repo}/labels/${BUG_REPORT_LABEL}`);
    return true;
  } catch (err) {
    if (!isNotFound(err)) return false;
  }
  try {
    await client.request(`/repos/${owner}/${repo}/labels`, {
      method: "POST",
      body: { name: BUG_REPORT_LABEL, color: "d73a4a", description: "Something isn't working" },
    });
    return true;
  } catch {
    return false;
  }
}

export async function fileBugReport(rawInput: unknown, deps: BugReportDeps): Promise<BugReportResult> {
  const parsed = bugReportRequestSchema.safeParse(rawInput);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    const where = issue?.path.length ? `${issue.path.join(".")}: ` : "";
    throw new BugReportInputError(`Invalid bug report — ${where}${issue?.message ?? "malformed request"}`);
  }
  const input = parsed.data;
  if (input.screenshot) decodeScreenshot(input.screenshot);

  const now = deps.now?.() ?? new Date();
  const repository = deps.repository ?? BUG_REPORT_REPOSITORY;
  const warnings: string[] = [];

  if (deps.dryRun) {
    const body = buildBugReportBody({
      description: input.description,
      context: input.context,
      screenshotUrl: input.screenshot ? "https://example.invalid/dry-run-screenshot.png" : null,
    });
    return { ok: true, dryRun: true, issue: null, screenshotUrl: null, warnings, body };
  }

  const token = await deps.resolveToken();
  if (!token) {
    throw new Error(
      "No GitHub credential is available to file the issue. Set GITHUB_TOKEN (or GH_TOKEN) for the API process, or run `gh auth login`.",
    );
  }
  const config = parseGithubConfig({ repository, token, apiBaseUrl: deps.apiBaseUrl }, {});
  const client = createGithubClient(config, deps.fetch);

  let screenshotUrl: string | null = null;
  if (input.screenshot) {
    try {
      screenshotUrl = await uploadBugReportScreenshot(client, {
        owner: config.owner,
        repo: config.repo,
        webBase: webBase(config.apiBaseUrl),
        dataUrl: input.screenshot,
        now,
      });
    } catch (err) {
      const reason = isGithubAuthError(err)
        ? `the credential cannot write to ${repository} (it needs Contents: write)`
        : redactGithubSecrets(err instanceof Error ? err.message : String(err));
      warnings.push(`The screenshot could not be uploaded, so the issue was filed without it: ${reason}`);
    }
  }

  const labelled = await ensureBugLabel(client, config.owner, config.repo);
  if (!labelled) warnings.push(`The "${BUG_REPORT_LABEL}" label could not be applied.`);

  const body = buildBugReportBody({ description: input.description, context: input.context, screenshotUrl });
  const createIssue = (labels: string[]) =>
    client.request<{ number?: number; html_url?: string }>(`/repos/${config.owner}/${config.repo}/issues`, {
      method: "POST",
      body: { title: input.title, body, ...(labels.length ? { labels } : {}) },
    });

  let created;
  try {
    created = await createIssue(labelled ? [BUG_REPORT_LABEL] : []);
  } catch (err) {
    // Without push access GitHub can reject labels on create; the report matters more than the label.
    if (!labelled || !/label/i.test(err instanceof Error ? err.message : "")) throw err;
    warnings.push(`The "${BUG_REPORT_LABEL}" label could not be applied.`);
    created = await createIssue([]);
  }

  return {
    ok: true,
    dryRun: false,
    issue: { number: Number(created.number ?? 0), url: String(created.html_url ?? "") },
    screenshotUrl,
    warnings,
    body,
  };
}
