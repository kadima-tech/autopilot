import { execFile } from "node:child_process";
import { chmod, mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { AdapterContext } from "./adapters/types";

const run = promisify(execFile);

/**
 * The agent's pull-request tool.
 *
 * Every harness here can run a shell command, but their tool/MCP support is
 * different or absent. A tiny executable on PATH is therefore the one interface
 * all of them share: it takes the title and description, calls the control
 * plane with the run-scoped token, and the platform opens the PR after it has
 * committed the work.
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
 */
const fs = require("node:fs");

const url = process.env.AUTOPILOT_TOOL_URL;
const token = process.env.AUTOPILOT_TOOL_TOKEN;

function usage(message) {
  if (message) console.error("autopilot: " + message);
  console.error('usage: autopilot pr open --title "..." [--body "..."] [--body-file FILE] [--draft]');
  process.exit(2);
}

function takeValue(argv, index, flag) {
  const value = argv[index + 1];
  if (value === undefined || value.startsWith("--")) usage(flag + " needs a value");
  return value;
}

const argv = process.argv.slice(2);
if (!url || !token) usage("this command is only available inside an Autopilot run");

let title;
let body = "";
let bodyFile;
let draft = false;
let asJson = false;

if (argv[0] === "pr" && argv[1] === "open") {
  // supported form
} else if (argv[0] === "open-pr" || argv[0] === "open_pull_request") {
  // short form
} else if (argv[0] === "help" || argv[0] === "--help" || argv[0] === "-h" || argv.length === 0) {
  usage();
} else {
  usage("unknown command");
}

const rest = argv[0] === "pr" ? argv.slice(2) : argv.slice(1);
for (let i = 0; i < rest.length; i += 1) {
  const arg = rest[i];
  if (arg === "--title" || arg === "-t") {
    title = takeValue(rest, i, arg);
    i += 1;
  } else if (arg === "--body" || arg === "-b") {
    body = takeValue(rest, i, arg);
    i += 1;
  } else if (arg === "--description" || arg === "-d") {
    body = takeValue(rest, i, arg);
    i += 1;
  } else if (arg === "--body-file" || arg === "-F") {
    bodyFile = takeValue(rest, i, arg);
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

const payload = JSON.stringify({ title: String(title).trim(), body: String(body || ""), draft });

fetch(url, {
  method: "POST",
  headers: {
    authorization: "Bearer " + token,
    "content-type": "application/json",
  },
  body: payload,
})
  .then(async (res) => {
    const data = await res.json().catch(() => ({ ok: false, error: "invalid response from Autopilot" }));
    if (!res.ok || data.ok === false) {
      console.error("autopilot: " + (data.error || "the pull request could not be recorded"));
      process.exit(1);
    }
    if (asJson) console.log(JSON.stringify(data));
    else {
      const result = data.result || {};
      console.log(result.message || "Pull request recorded. Autopilot will open it when the run finishes.");
      if (result.url) console.log(result.url);
    }
  })
  .catch((err) => {
    console.error("autopilot: could not reach the control plane: " + (err && err.message ? err.message : String(err)));
    process.exit(1);
  });
`;

const WRAPPER = (nodePath: string) => `#!/bin/sh\nexec ${JSON.stringify(nodePath)} "$(dirname "$0")/autopilot.cjs" "$@"\n`;

/**
 * Materialise the per-run tool and return the environment that advertises it.
 *
 * Adapters spread this into the harness env, so PATH, URL and token travel
 * together and two concurrent runs can never see each other's token.
 */
export async function agentToolEnv(ctx: AdapterContext): Promise<Record<string, string>> {
  if (!ctx.tools) return {};
  const { stdout } = await run("git", ["rev-parse", "--absolute-git-dir"], { cwd: ctx.worktree });
  const binDir = path.join(stdout.trim(), "autopilot", "bin");
  await mkdir(binDir, { recursive: true });
  const script = path.join(binDir, "autopilot.cjs");
  await writeFile(script, TOOL_SCRIPT, "utf8");
  const wrapper = path.join(binDir, "autopilot");
  await writeFile(wrapper, WRAPPER(process.execPath), "utf8");
  await chmod(wrapper, 0o755);
  await chmod(script, 0o755).catch(() => undefined);

  return {
    PATH: `${binDir}${path.delimiter}${process.env.PATH ?? ""}`,
    AUTOPILOT_TOOL_URL: ctx.tools.openChangeUrl,
    AUTOPILOT_TOOL_TOKEN: ctx.tools.token,
  };
}
