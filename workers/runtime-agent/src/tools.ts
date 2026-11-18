import { execFile } from "node:child_process";
import { chmod, mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { existsSync } from "node:fs";
import type { AdapterContext } from "./adapters/types";
import { homeDir } from "./util/paths";

const run = promisify(execFile);

/**
 * The agent's run tools.
 *
 * Every harness here can run a shell command, but their tool/MCP support is
 * different or absent. A tiny executable on PATH is therefore the one interface
 * all of them share: it calls the control plane with the run-scoped token, and
 * the platform records the result. Which verbs work is decided by the lease's
 * tool grants (`chat.toolGrants`): each verb maps to one grant, and a verb whose
 * grant is missing is refused before anything is sent.
 *
 *   autopilot pr open …               — pr.open: describe the pull request the platform will open
 *   autopilot image add …             — image.add: publish a screenshot so the user can see the change
 *   autopilot image unavailable …     — image.add: say why a screenshot of a visual change could not be captured
 *   autopilot memory propose …        — memory.propose: surface a candidate learning for PM assessment
 *   autopilot discovery record …      — discovery.record: record what discovery found on an engineering ticket
 *   autopilot planning <tool> …       — planning.<tool>: PM and breakout project tools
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
 *   autopilot image unavailable --reason "..."
 *   autopilot screenshot <file> [--caption "..."]
 *   autopilot memory propose --input JSON | --input-file FILE
 *   autopilot discovery record --input JSON | --input-file FILE
 *   autopilot tool <key> [JSON | --input-file FILE]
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
const grants = config.grants || {};
const token = process.env.AUTOPILOT_TOOL_TOKEN || config.token || "";
const POST_TIMEOUT_MS = Number(config.postTimeoutMs) || 60000;
const PLANNING_TOOLS = ["context", "focus", "action", "plan", "refine", "note", "config"];

function usage(message) {
  if (message) console.error("autopilot: " + message);
  console.error("usage:");
  console.error('  autopilot pr open --title "..." [--body "..."] [--body-file FILE] [--draft]');
  console.error('  autopilot image add <file> [--caption "..."]');
  console.error('  autopilot image unavailable --reason "..."');
  console.error('  autopilot screenshot <file> [--caption "..."]');
  console.error('  autopilot discovery record --input JSON | --input-file FILE');
  console.error('  autopilot planning context|focus|action|plan|refine|note|config [--input JSON | --input-file FILE]');
  console.error('  autopilot tool <key> [JSON | --input-file FILE]');
  process.exit(2);
}

function takeValue(argv, index, flag) {
  const value = argv[index + 1];
  if (value === undefined || value.startsWith("--")) usage(flag + " needs a value");
  return value;
}

function post(url, payload, onSuccess) {
  if (!token) usage("this command is only available inside an Autopilot run");
  fetch(url, {
    method: "POST",
    headers: {
      authorization: "Bearer " + token,
      "content-type": "application/json",
    },
    body: JSON.stringify(payload),
    signal: AbortSignal.timeout(POST_TIMEOUT_MS),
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
      if (err && err.name === "TimeoutError") {
        console.error(
          "autopilot: the control plane did not answer within " + Math.round(POST_TIMEOUT_MS / 1000) +
            " seconds. The action may still be applying: do not retry it blindly. Check what was recorded first" +
            " (for a planning tool, run: autopilot planning context) and retry only if it is missing.",
        );
        process.exit(1);
      }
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

function publishImage(argv, url) {
  const file = argv[0];
  if (!file || file.startsWith("--")) usage("image add needs a file path");
  let caption = "";
  for (let i = 1; i < argv.length; i += 1) {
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
    url,
    { name: path.basename(file), mimeType: mimeType, data: data.toString("base64"), caption: caption },
    (response) => {
      const result = response.result || {};
      console.log(result.message || "Image published.");
      if (result.url) console.log(result.url);
      else if (result.image && result.image.id) console.log(result.image.id);
    },
  );
}

function reportImageUnavailable(argv, url) {
  let reason = "";
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--reason" || arg === "-r") {
      reason = takeValue(argv, i, arg);
      i += 1;
    } else if (arg === "--help" || arg === "-h") {
      usage();
    } else {
      usage("unknown option " + arg);
    }
  }
  if (!reason.trim()) usage("image unavailable needs --reason");
  post(url, { unavailable: reason }, (response) => {
    const result = response.result || {};
    console.log(result.message || "Recorded.");
  });
}

function openPullRequest(argv, url) {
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

  post(url, { title: String(title).trim(), body: String(body || ""), draft: draft }, (response) => {
    if (asJson) {
      console.log(JSON.stringify(response));
      return;
    }
    const result = response.result || {};
    console.log(result.message || "Pull request recorded. Autopilot will open it when the run finishes.");
    if (result.url) console.log(result.url);
  });
}

function memoryPropose(argv, url) {
  if (argv[0] !== "propose") usage("memory supports propose");
  const args = argv.slice(1);
  let input = {};
  if (args.length) {
    if (args.length !== 2 || !["--input", "--input-file"].includes(args[0])) usage("use --input JSON or --input-file FILE");
    try { input = JSON.parse(args[0] === "--input-file" ? fs.readFileSync(args[1], "utf8") : args[1]); }
    catch { usage("invalid JSON input"); }
  }
  post(url, input, data => {
    const result = data.result || {};
    console.log(result.message || "Candidate learning recorded. No memory was written.");
    if (result.candidateId) console.log(result.candidateId);
  });
}

function discoveryRecord(argv, url) {
  if (argv[0] !== "record") usage("discovery supports record");
  const args = argv.slice(1);
  let input = {};
  if (args.length) {
    if (args.length !== 2 || !["--input", "--input-file"].includes(args[0])) usage("use --input JSON or --input-file FILE");
    try { input = JSON.parse(args[0] === "--input-file" ? fs.readFileSync(args[1], "utf8") : args[1]); }
    catch { usage("invalid JSON input"); }
  }
  post(url, input, data => {
    const result = data.result || {};
    console.log(result.message || "Discovery recorded.");
  });
}

function planningTool(argv, url) {
  const tool = argv.shift();
  let input = {};
  if (argv.length) {
    if (argv.length !== 2 || !["--input", "--input-file"].includes(argv[0])) usage("use --input JSON or --input-file FILE");
    try { input = JSON.parse(argv[0] === "--input-file" ? fs.readFileSync(argv[1], "utf8") : argv[1]); }
    catch { usage("invalid JSON input"); }
  }
  post(url, { tool, input }, data => console.log(JSON.stringify(data)));
}
/** A tool a plugin provides: its key is the grant, its input one JSON value. */
function pluginTool(argv, url) {
  argv.shift();
  let input = {};
  if (argv.length) {
    const fromFile = argv[0] === "--input-file";
    if (argv.length !== (fromFile ? 2 : 1)) usage("pass the input as one JSON argument or --input-file FILE");
    try { input = JSON.parse(fromFile ? fs.readFileSync(argv[1], "utf8") : argv[0]); }
    catch { usage("invalid JSON input"); }
  }
  post(url, { input }, data => console.log(JSON.stringify(data.result === undefined ? data : data.result)));
}
/**
 * Claude Code PreToolUse hook: ask Autopilot whether the call may run, and wait
 * for the user when it is not covered by an approval rule. Any failure denies
 * with a reason the model can read, never a silent hang.
 */
function approvalHook() {
  const url = config.approvalUrl || "";
  const deadline = Date.now() + (Number(config.approvalTimeoutMs) || 25 * 60 * 1000);
  const answer = (decision, reason) => {
    console.log(JSON.stringify({
      hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: decision, permissionDecisionReason: reason },
    }));
    process.exit(0);
  };
  let event;
  try { event = JSON.parse(fs.readFileSync(0, "utf8")); }
  catch { answer("deny", "Autopilot could not read the tool request."); }
  if (!url || !token) process.exit(0);
  const call = (target, init) =>
    fetch(target, { ...init, headers: { authorization: "Bearer " + token, "content-type": "application/json" } })
      .then(async (res) => {
        const data = await res.json().catch(() => ({ ok: false, error: "invalid response from Autopilot" }));
        if (!res.ok || data.ok === false) throw new Error(data.error || "request failed");
        return data.result || {};
      });
  const settle = (result) => {
    if (result.decision === "allow") answer("allow", "Approved in Autopilot.");
    if (result.decision === "deny") {
      answer("deny", "The user denied this in Autopilot." + (result.note ? " " + result.note : "") + " Do not retry it; find another way or explain what you need.");
    }
    if (Date.now() > deadline) answer("deny", "Nobody approved this in Autopilot in time. Continue without it and say what still needs to run.");
    setTimeout(() => call(url + "/" + encodeURIComponent(result.approvalId), { method: "GET" }).then((next) => settle({ ...next, approvalId: result.approvalId }), fail), 2000);
  };
  const fail = (err) => answer("deny", "Autopilot could not decide on this tool call: " + (err && err.message ? err.message : String(err)));
  call(url, { method: "POST", body: JSON.stringify({ tool: event.tool_name, input: event.tool_input || {} }) }).then(settle, fail);
}

/** Each verb (and alias) names the grant it needs; an un-granted verb never reaches the control plane. */
const VERBS = [
  { words: ["pr", "open"], grant: () => "pr.open", run: openPullRequest },
  { words: ["open-pr"], grant: () => "pr.open", run: openPullRequest },
  { words: ["open_pull_request"], grant: () => "pr.open", run: openPullRequest },
  { words: ["image", "add"], grant: () => "image.add", run: publishImage },
  { words: ["image", "unavailable"], grant: () => "image.add", run: reportImageUnavailable },
  { words: ["screenshot"], grant: () => "image.add", run: publishImage },
  {
    words: ["memory"],
    grant: (args) => {
      if (args[0] !== "propose") usage("memory supports propose");
      return "memory.propose";
    },
    refusal: () => "memory propose is not available on this run",
    run: memoryPropose,
  },
  {
    words: ["discovery"],
    grant: (args) => {
      if (args[0] !== "record") usage("discovery supports record");
      return "discovery.record";
    },
    refusal: () => "discovery record is not available on this run",
    run: discoveryRecord,
  },
  {
    words: ["planning"],
    grant: (args) => {
      if (!PLANNING_TOOLS.includes(args[0])) usage("planning supports context, focus, action, plan, refine, note and config");
      return "planning." + args[0];
    },
    refusal: (args) => "planning " + args[0] + " is not available on this run",
    run: planningTool,
  },
  {
    words: ["tool"],
    grant: (args) => {
      if (!args[0]) usage("tool needs the tool's key");
      return args[0];
    },
    refusal: (args) => "the tool " + args[0] + " is not available on this run",
    run: pluginTool,
  },
];

const argv = process.argv.slice(2);
const verb = VERBS.find((entry) => entry.words.every((word, index) => argv[index] === word));
if (argv[0] === "approval" && argv[1] === "hook") approvalHook();
else if (verb) {
  const args = argv.slice(verb.words.length);
  const url = grants[verb.grant(args)] || "";
  if (!url) usage(verb.refusal ? verb.refusal(args) : "this command is not available on this run");
  verb.run(args, url);
} else if (argv[0] === "help" || argv[0] === "--help" || argv[0] === "-h" || argv.length === 0) usage();
else usage("unknown command");
`;

/** How long a tool call waits for the user before the hook denies it. */
export const APPROVAL_WAIT_MS = 25 * 60 * 1000;

const WRAPPER = (nodePath: string) => `#!/bin/sh\nexec ${JSON.stringify(nodePath)} "$(dirname "$0")/autopilot.cjs" "$@"\n`;

/**
 * Materialise the per-run tools and return the environment that advertises them.
 *
 * Adapters spread this into the harness env, so PATH, URLs and token travel
 * together and two concurrent runs can never see each other's token. Only
 * granted verbs get a URL; the CLI refuses the rest (a repository without a
 * review remote has no `pr.open`) rather than calling a dead endpoint.
 */
/**
 * PATH with the usual developer toolchain directories appended.
 *
 * A worker started by launchd, systemd or a menu-bar app gets a minimal PATH
 * without `~/.cargo/bin`, `~/.local/bin` or Homebrew, so an agent reports "no
 * Rust toolchain" on a machine that has one. Only directories that exist and
 * are not already on PATH are added, after the inherited entries, so nothing
 * the worker chose is shadowed.
 */
export function toolchainPath(base: string = process.env.PATH ?? "", home: string = homeDir()): string {
  const present = new Set(base.split(path.delimiter).filter(Boolean));
  const candidates = [
    home && path.join(home, ".cargo", "bin"),
    home && path.join(home, ".local", "bin"),
    home && path.join(home, "go", "bin"),
    "/opt/homebrew/bin",
    "/opt/homebrew/sbin",
    "/usr/local/bin",
    "/usr/local/sbin",
  ].filter((dir): dir is string => Boolean(dir) && !present.has(dir as string) && existsSync(dir as string));
  return [...present, ...candidates].join(path.delimiter);
}

/**
 * Where an agent installs a missing runtime or compiler: one directory per
 * project, so nothing is installed system-wide and nothing needs setting up on
 * the worker by hand. Its `bin` directories are on PATH (after the worker's own
 * tools, which win), and the rustup/cargo homes point at it only when the agent
 * sets them for an install, so an existing user toolchain is left alone.
 */
async function toolchainEnv(ctx: AdapterContext): Promise<{ home: string; path: string }> {
  // Shared by every run of the repository and kept out of the worktree, so
  // installs are never committed and the next run reuses them.
  let home = path.join(ctx.worktree, ".autopilot", "toolchains");
  if (ctx.workspaceKind !== "scratch") {
    const raw = (await run("git", ["rev-parse", "--git-common-dir"], { cwd: ctx.worktree })).stdout.trim();
    home = path.join(path.isAbsolute(raw) ? raw : path.resolve(ctx.worktree, raw), "autopilot", "toolchains");
  }
  const bins = [path.join(home, "bin"), path.join(home, "cargo", "bin")];
  await Promise.all(bins.map((dir) => mkdir(dir, { recursive: true })));
  return { home, path: [toolchainPath(), ...bins].join(path.delimiter) };
}

export async function agentToolEnv(ctx: AdapterContext): Promise<Record<string, string>> {
  const toolchain = await toolchainEnv(ctx).catch(() => null);
  const toolchainVars: Record<string, string> = toolchain ? { AUTOPILOT_TOOLCHAIN_HOME: toolchain.home } : {};
  const basePath = toolchain?.path ?? toolchainPath();
  if (!ctx.tools) return { PATH: basePath, ...toolchainVars };
  const grants: Record<string, string> = Object.fromEntries((ctx.toolGrants ?? []).map((grant) => [grant.id, grant.url]));
  const gitDir = ctx.workspaceKind === "scratch"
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

  // The token also travels in env for harnesses that pass it through; the
  // file covers harnesses that scrub it.
  const approvalUrl = ctx.tools.approvalUrl ?? "";
  await writeFile(path.join(binDir, "autopilot-tool.json"), JSON.stringify({ grants, approvalUrl, approvalTimeoutMs: APPROVAL_WAIT_MS, token: ctx.tools.token }, null, 2), {
    encoding: "utf8",
    mode: 0o600,
  });

  return {
    PATH: `${binDir}${path.delimiter}${basePath}`,
    ...toolchainVars,
    AUTOPILOT_TOOL_URL: grants["pr.open"] ?? "",
    AUTOPILOT_IMAGE_URL: grants["image.add"] ?? "",
    AUTOPILOT_MEMORY_URL: grants["memory.propose"] ?? "",
    AUTOPILOT_TOOL_TOKEN: ctx.tools.token,
  };
}
