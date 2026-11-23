import { createHash, randomBytes } from "node:crypto";
import {
  BUG_REPORT_MAX_EARLIER,
  BUG_REPORT_MAX_SCREENSHOT_BYTES,
  bugReportRequestSchema,
  type BugReportCallerKind,
  type BugReportComputer,
  type BugReportContext,
  type BugReportEarlierAttempt,
  type BugReportFailingCall,
  type BugReportResult,
} from "@autopilot/contracts";
import { BUG_REPORT_EARLIER_HEADING, BUG_REPORT_SYMPTOM_PREFIX } from "@autopilot/contracts/repeat-report";
import {
  AUTOPILOT_REPOSITORY,
  createGithubClient,
  githubWebBase,
  isGithubAuthError,
  parseGithubConfig,
  redactGithubSecrets,
  type GithubClient,
  type GithubFetchLike,
} from "./github";

export const BUG_REPORT_REPOSITORY = AUTOPILOT_REPOSITORY;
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

const CALLER_LABEL: Record<BugReportCallerKind, string> = {
  workstream: "Engineering run",
  canvas: "Canvas turn",
  pm: "PM turn",
  design: "Design turn",
};

/** `/[a-z]+_[0-9a-f]{6,}/` ids, timestamps and numbers vary between two reports of one failure. */
function normalizeError(error: string): string {
  return error
    .toLowerCase()
    .replace(/\d{4}-\d{2}-\d{2}t[\d:.]+z?/g, "<time>")
    .replace(/\b[a-z]+_[0-9a-f]{6,}\b/g, "<id>")
    .replace(/\d+/g, "#")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, 500);
}

/**
 * The symptom a failing call is: who called, which tool, and the error with
 * what varies between attempts taken out. Two reports of the same failure get
 * the same key, so a follow-up finds the attempts before it.
 */
export function bugReportSymptom(call: BugReportFailingCall): string {
  const hash = createHash("sha256").update([call.callerKind, call.toolId.trim(), normalizeError(call.error)].join("\n"));
  return `${BUG_REPORT_SYMPTOM_PREFIX}${hash.digest("hex").slice(0, 12)}`;
}

function computerCell(computer: BugReportComputer | undefined): string {
  if (!computer) return "—";
  const parts = [cell(computer.name)];
  if (computer.runtime) parts.push(`runtime ${code(computer.runtime.id)} · ${cell(computer.runtime.status)}`);
  else parts.push("no runtime on this computer");
  if (computer.machineId) parts.push(`machine ${code(computer.machineId)}`);
  if (computer.host) parts.push(`host ${code(computer.host)}`);
  return parts.join(" · ");
}

function failingCallSection(call: BugReportFailingCall): string {
  const rows: Array<[string, string]> = [
    ["Surface", `${code(call.surface)} (${code(call.surfaceId)})`],
    ["Caller", CALLER_LABEL[call.callerKind]],
    ["Tool", code(call.toolId)],
    ["Symptom", code(bugReportSymptom(call))],
  ];
  if (call.command) rows.push(["Command", code(call.command)]);
  return ["### Failing call", table(rows), fenced(call.error.trim() || "(no error text)", "text")].join("\n\n");
}

function link(number: number, url: string): string {
  return url ? `[#${number}](${url})` : `#${number}`;
}

function earlierSection(earlier: BugReportEarlierAttempt[]): string {
  const lines = earlier.map((attempt) => {
    const head = `- ${link(attempt.number, attempt.url)}${attempt.title ? ` ${cell(attempt.title)}` : ""}${attempt.state ? ` (${cell(attempt.state)})` : ""}`;
    const prs = attempt.pullRequests.length
      ? attempt.pullRequests.map((pr) => `${link(pr.number, pr.url)}${pr.title ? ` ${cell(pr.title)}` : ""} (${cell(pr.state)})`).join("; ")
      : "none linked";
    return `${head}\n  - Pull requests: ${prs}`;
  });
  return [BUG_REPORT_EARLIER_HEADING, "This symptom was reported before and still fails after these attempts.", lines.join("\n")].join(
    "\n\n",
  );
}

export function buildBugReportBody(input: {
  description: string;
  context: BugReportContext;
  screenshotUrl?: string | null;
  earlier?: BugReportEarlierAttempt[];
}): string {
  const { context } = input;
  const { view, selection, app, runtime, environment, errors } = context;
  const parts: string[] = [BUG_REPORT_MARKER];

  parts.push("### Description", input.description.trim() || "_No description provided._");

  if (context.failingCall) parts.push(failingCallSection(context.failingCall));
  if (input.earlier?.length) parts.push(earlierSection(input.earlier));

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
      ["Computer", computerCell(context.computer)],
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

  const footer = "---\n_Filed from the Autopilot app bug reporter._";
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

function pullRequestState(issue: any): string {
  if (issue?.pull_request?.merged_at) return "merged";
  return String(issue?.state ?? "");
}

/**
 * The earlier reports of this symptom: the ones the user named, then the ones
 * whose body carries the same symptom key. Each comes with the pull requests
 * that referenced it. A lookup that fails leaves that report with its number
 * only, and says so in `warnings`.
 */
export async function findEarlierAttempts(
  client: GithubClient,
  input: { owner: string; repo: string; named: number[]; symptom: string | null; warnings: string[] },
): Promise<BugReportEarlierAttempt[]> {
  const repoPath = `/repos/${input.owner}/${input.repo}`;
  const numbers = [...input.named];
  if (input.symptom) {
    try {
      const q = `repo:${input.owner}/${input.repo} is:issue "${input.symptom}"`;
      const found = await client.request<{ items?: Array<{ number?: number; pull_request?: unknown }> }>(
        `/search/issues?q=${encodeURIComponent(q)}&per_page=${BUG_REPORT_MAX_EARLIER}`,
      );
      for (const item of found.items ?? []) {
        if (typeof item.number === "number" && !item.pull_request) numbers.push(item.number);
      }
    } catch (err) {
      warnLookup(input, "Earlier reports of this symptom could not be searched", err);
    }
  }
  const unique = [...new Set(numbers)].slice(0, BUG_REPORT_MAX_EARLIER);
  const attempts: BugReportEarlierAttempt[] = [];
  for (const number of unique) {
    const attempt: BugReportEarlierAttempt = { number, url: "", title: "", state: "", pullRequests: [] };
    try {
      const issue = await client.request<any>(`${repoPath}/issues/${number}`);
      attempt.url = String(issue?.html_url ?? "");
      attempt.title = String(issue?.title ?? "");
      attempt.state = String(issue?.state ?? "");
      const timeline = await client.request<any[]>(`${repoPath}/issues/${number}/timeline?per_page=100`);
      const seen = new Set<number>();
      for (const event of Array.isArray(timeline) ? timeline : []) {
        const source = event?.event === "cross-referenced" ? event?.source?.issue : null;
        if (!source?.pull_request || typeof source.number !== "number" || seen.has(source.number)) continue;
        seen.add(source.number);
        attempt.pullRequests.push({
          number: source.number,
          url: String(source.html_url ?? ""),
          title: String(source.title ?? ""),
          state: pullRequestState(source),
        });
      }
    } catch (err) {
      warnLookup(input, `Issue #${number} could not be read`, err);
    }
    attempts.push(attempt);
  }
  return attempts;
}

function warnLookup(input: { warnings: string[] }, what: string, err: unknown): void {
  const reason = isGithubAuthError(err)
    ? "the credential cannot read issues"
    : redactGithubSecrets(err instanceof Error ? err.message : String(err));
  input.warnings.push(`${what}: ${reason}`);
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
    // No GitHub calls: the reports the user named are linked by number alone.
    const earlier = input.earlierIssues.map((number) => ({ number, url: "", title: "", state: "", pullRequests: [] }));
    const body = buildBugReportBody({
      description: input.description,
      context: input.context,
      screenshotUrl: input.screenshot ? "https://example.invalid/dry-run-screenshot.png" : null,
      earlier,
    });
    return { ok: true, dryRun: true, issue: null, screenshotUrl: null, warnings, earlier, body };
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
        webBase: githubWebBase(config.apiBaseUrl),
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

  const earlier = await findEarlierAttempts(client, {
    owner: config.owner,
    repo: config.repo,
    named: input.earlierIssues,
    symptom: input.context.failingCall ? bugReportSymptom(input.context.failingCall) : null,
    warnings,
  });

  const labelled = await ensureBugLabel(client, config.owner, config.repo);
  if (!labelled) warnings.push(`The "${BUG_REPORT_LABEL}" label could not be applied.`);

  const body = buildBugReportBody({ description: input.description, context: input.context, screenshotUrl, earlier });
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
    earlier,
    body,
  };
}
