import { execFile } from "node:child_process";
import { chmod, mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { AdapterContext } from "./adapters/types";

const run = promisify(execFile);

/**
 * The agent's run tools.
 *
 * Every harness here can run a shell command, but their tool/MCP support is
 * different or absent. A tiny executable on PATH is therefore the one interface
 * all of them share: it calls the control plane with the run-scoped token, and
 * the platform records the result. Two verbs share it:
 *
 *   autopilot pr open …     — describe the pull request the platform will open
 *   autopilot image add …   — publish a screenshot so the user can see the change
 *   autopilot repo mismatch — report that the advisory repository map is wrong
 *
 * The executable lives in the run's git dir, not the worktree: it must not be
 * committed, and it is reclaimed with the worktree.
 */

const TOOL_SCRIPT = String.raw`#!/usr/bin/env node
/**
 * Autopilot run tool. Generated per run; do not edit.
 *
 *   autopilot pr open --title "..." --body "..." [--draft]
 *   autopilot pr open --title "..." --body-file notes.md
 *   autopilot image add <file> [--caption "..."]
 *   autopilot screenshot <file> [--caption "..."]
 *   autopilot repo mismatch --detail "..." [--path "..."] [--kind "..."]
 */
const fs = require("node:fs");
const path = require("node:path");

/**
 * Some harnesses run shell commands with a scrubbed environment: PATH survives,
 * but anything that looks like a secret is dropped. So the run's credentials are
 * also written next to this script and read from there when the env is missing.
 */
function runConfig() {
  try {
    const file = path.join(__dirname, "autopilot-tool.json");
    return JSON.parse(fs.readFileSync(file, "utf8"));
  } catch {
    return {};
  }
}
const config = runConfig();
const prUrl = process.env.AUTOPILOT_TOOL_URL || config.openChangeUrl || "";
const imageUrl = process.env.AUTOPILOT_IMAGE_URL || config.imageUrl || "";
const repoMismatchUrl = process.env.AUTOPILOT_REPO_MISMATCH_URL || config.repoMismatchUrl || "";
const token = process.env.AUTOPILOT_TOOL_TOKEN || config.token || "";
const planningUrl = config.planningUrl || "";

function usage(message) {
  if (message) console.error("autopilot: " + message);
  console.error("usage:");
  console.error('  autopilot pr open --title "..." [--body "..."] [--body-file FILE] [--draft]');
  console.error('  autopilot image add <file> [--caption "..."]');
  console.error('  autopilot screenshot <file> [--caption "..."]');
  console.error('  autopilot repo mismatch --detail "..." [--path "..."] [--kind "..."]');
  console.error('  autopilot planning context|focus|action|plan|refine|note [--input JSON | --input-file FILE]');
  process.exit(2);
}

function takeValue(argv, index, flag) {
  const value = argv[index + 1];
  if (value === undefined || value.startsWith("--")) usage(flag + " needs a value");
  return value;
}

function post(url, payload, onSuccess) {
  if (!url) usage("this command is not available on this run");
  if (!token) usage("this command is only available inside an Autopilot run");
  fetch(url, {
    method: "POST",
    headers: {
      authorization: "Bearer " + token,
      "content-type": "application/json",
    },
    body: JSON.stringify(payload),
  })
    .then(async (res) => {
      const data = await res.json().catch(() => ({ ok: false, error: "invalid response from Autopilot" }));
      if (!res.ok || data.ok === false) {
        console.error("autopilot: " + (data.error || "the request could not be recorded"));
        process.exit(1);
      }
      onSuccess(data);
    })
    .catch((err) => {
      console.error("autopilot: could not reach the control plane: " + (err && err.message ? err.message : String(err)));
      process.exit(1);
    });
}

const MIME = {
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".webp": "image/webp",
  ".avif": "image/avif",
};

function publishImage(argv, startIndex) {
  const file = argv[startIndex];
  if (!file || file.startsWith("--")) usage("image add needs a file path");
  let caption = "";
  for (let i = startIndex + 1; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--caption" || arg === "-c") {
      caption = takeValue(argv, i, arg);
      i += 1;
    } else if (arg === "--help" || arg === "-h") {
      usage();
    } else {
      usage("unknown option " + arg);
    }
  }
  let data;
  try {
    data = fs.readFileSync(file);
  } catch (err) {
    console.error("autopilot: could not read " + file + ": " + (err && err.message ? err.message : String(err)));
    process.exit(1);
  }
  const mimeType = MIME[path.extname(file).toLowerCase()] || "image/png";
  post(
    imageUrl,
    { name: path.basename(file), mimeType: mimeType, data: data.toString("base64"), caption: caption },
    (response) => {
      const result = response.result || {};
      console.log(result.message || "Image published.");
      if (result.url) console.log(result.url);
      else if (result.image && result.image.id) console.log(result.image.id);
    },
  );
}

function openPullRequest(argv) {
  let title;
  let body = "";
  let bodyFile;
  let draft = false;
  let asJson = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--title" || arg === "-t") {
      title = takeValue(argv, i, arg);
      i += 1;
    } else if (arg === "--body" || arg === "-b") {
      body = takeValue(argv, i, arg);
      i += 1;
    } else if (arg === "--description" || arg === "-d") {
      body = takeValue(argv, i, arg);
      i += 1;
    } else if (arg === "--body-file" || arg === "-F") {
      bodyFile = takeValue(argv, i, arg);
      i += 1;
    } else if (arg === "--draft") {
      draft = true;
    } else if (arg === "--json") {
      asJson = true;
    } else if (arg === "--help" || arg === "-h") {
      usage();
    } else {
      usage("unknown option " + arg);
    }
  }

  if (bodyFile) {
    body = bodyFile === "-" ? fs.readFileSync(0, "utf8") : fs.readFileSync(bodyFile, "utf8");
  }
  if (!title || !String(title).trim()) usage("a pull request title is required");

  post(prUrl, { title: String(title).trim(), body: String(body || ""), draft: draft }, (response) => {
    if (asJson) {
      console.log(JSON.stringify(response));
      return;
    }
    const result = response.result || {};
    console.log(result.message || "Pull request recorded. Autopilot will open it when the run finishes.");
    if (result.url) console.log(result.url);
  });
}

function reportRepoMismatch(argv) {
  let detail = "";
  let kind = "";
  const paths = [];
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--detail" || arg === "-d") {
      detail = takeValue(argv, i, arg);
      i += 1;
    } else if (arg === "--path" || arg === "-p") {
      paths.push(takeValue(argv, i, arg));
      i += 1;
    } else if (arg === "--kind" || arg === "-k") {
      kind = takeValue(argv, i, arg);
      i += 1;
    } else if (arg === "--help" || arg === "-h") {
      usage();
    } else {
      usage("unknown option " + arg);
    }
  }
  if (!detail.trim()) usage("repo mismatch needs --detail describing what disagreed");
  post(repoMismatchUrl, { detail: detail.trim(), paths: paths, kind: kind || undefined }, (response) => {
    const result = response.result || {};
    console.log(result.message || "Repository model mismatch recorded.");
    if (result.model && result.model.commit) console.log("Model commit: " + result.model.commit);
  });
}

function planningTool(argv) {
  const tool = argv.shift();
  if (!["context", "focus", "action", "plan", "refine", "note"].includes(tool)) usage("planning supports context, focus, action, plan, refine and note");
  let input = {};
  if (argv.length) {
    if (argv.length !== 2 || !["--input", "--input-file"].includes(argv[0])) usage("use --input JSON or --input-file FILE");
    try { input = JSON.parse(argv[0] === "--input-file" ? fs.readFileSync(argv[1], "utf8") : argv[1]); }
    catch { usage("invalid JSON input"); }
  }
  post(planningUrl, { tool, input }, data => console.log(JSON.stringify(data)));
}
const argv = process.argv.slice(2);
if (argv[0] === "planning") { planningTool(argv.slice(1)); }
else if (argv[0] === "repo" && argv[1] === "mismatch") reportRepoMismatch(argv.slice(2));
else
if (argv[0] === "pr" && argv[1] === "open") openPullRequest(argv.slice(2));
else if (argv[0] === "open-pr" || argv[0] === "open_pull_request") openPullRequest(argv.slice(1));
else if (argv[0] === "image" && argv[1] === "add") publishImage(argv, 2);
else if (argv[0] === "screenshot") publishImage(argv, 1);
else if (argv[0] === "help" || argv[0] === "--help" || argv[0] === "-h" || argv.length === 0) usage();
else usage("unknown command");
`;

const WRAPPER = (nodePath: string) => `#!/bin/sh\nexec ${JSON.stringify(nodePath)} "$(dirname "$0")/autopilot.cjs" "$@"\n`;

/**
 * Materialise the per-run tools and return the environment that advertises them.
 *
 * Adapters spread this into the harness env, so PATH, URLs and token travel
 * together and two concurrent runs can never see each other's token. The image
 * URL is present on every run; the PR URL is empty when the repository has no
 * review remote, and the CLI refuses that verb rather than calling a dead
 * endpoint.
 */
export async function agentToolEnv(ctx: AdapterContext): Promise<Record<string, string>> {
  if (!ctx.tools) return {};
  const gitDir = ctx.purpose === "planning"
    ? path.join(ctx.worktree, ".autopilot")
    : (await run("git", ["rev-parse", "--absolute-git-dir"], { cwd: ctx.worktree })).stdout.trim();
  const binDir = path.join(gitDir, "autopilot", "bin");
  await mkdir(binDir, { recursive: true });
  const script = path.join(binDir, "autopilot.cjs");
  await writeFile(script, TOOL_SCRIPT, "utf8");
  const wrapper = path.join(binDir, "autopilot");
  await writeFile(wrapper, WRAPPER(process.execPath), "utf8");
  await chmod(wrapper, 0o755);
  await chmod(script, 0o755).catch(() => undefined);

  // Env for harnesses that pass it through; the file for harnesses that scrub it.
  await writeFile(
    path.join(binDir, "autopilot-tool.json"),
    JSON.stringify(
      {
        openChangeUrl: ctx.tools.openChangeUrl ?? null,
        imageUrl: ctx.tools.imageUrl,
        planningUrl: ctx.tools.planningUrl,
        repoMismatchUrl: ctx.tools.repoMismatchUrl,
        token: ctx.tools.token,
      },
      null,
      2,
    ),
    { encoding: "utf8", mode: 0o600 },
  );

  return {
    PATH: `${binDir}${path.delimiter}${process.env.PATH ?? ""}`,
    AUTOPILOT_TOOL_URL: ctx.tools.openChangeUrl ?? "",
    AUTOPILOT_IMAGE_URL: ctx.tools.imageUrl,
    AUTOPILOT_REPO_MISMATCH_URL: ctx.tools.repoMismatchUrl ?? "",
    AUTOPILOT_TOOL_TOKEN: ctx.tools.token,
  };
}
