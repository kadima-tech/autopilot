import { execFile } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { stageWorktree } from "./shared";
import type { Adapter, AdapterContext } from "./types";

const run = promisify(execFile);

const GIT_ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "Autopilot",
  GIT_AUTHOR_EMAIL: "agent@localhost",
  GIT_COMMITTER_NAME: "Autopilot",
  GIT_COMMITTER_EMAIL: "agent@localhost",
};

async function git(cwd: string, ...args: string[]): Promise<string> {
  const { stdout } = await run("git", args, { cwd, env: GIT_ENV, maxBuffer: 32 * 1024 * 1024 });
  return stdout.trim();
}

const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

function slugify(input: string): string {
  return (
    input
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 40) || "task"
  );
}

function camelCase(input: string): string {
  return input.replace(/-([a-z0-9])/g, (_, c: string) => c.toUpperCase());
}

function countLines(text: string): number {
  return text.split("\n").length;
}

/**
 * Deterministic adapter used to exercise the whole pipeline without an LLM.
 *
 * It does real work in a real worktree: writes files, runs the project's test
 * suite, and commits. That is enough to prove the platform side (leases,
 * worktrees, event stream, projection, diff) end to end.
 */
export const runScripted: Adapter = async (ctx: AdapterContext) => {
  const { worktree, emit, signal, task } = ctx;
  const title = task.title;
  const objective = task.objective?.trim() || title;
  const slug = slugify(title);
  const fnName = camelCase(slug);
  const total = 5;
  let step = 0;

  const guard = () => {
    if (signal.aborted) throw new Error("cancelled by user");
  };
  const progress = (message: string) => {
    guard();
    step += 1;
    emit("run.progress", { message, step, total });
  };

  await pause(200);
  progress("Inspecting repository");

  const tracked = await git(worktree, "ls-files").catch(() => "");
  const fileList = tracked.split("\n").filter(Boolean);
  emit("tool.call", {
    name: "repo.tree",
    args: { path: "." },
    ok: true,
    output: fileList.slice(0, 40).join("\n"),
  });
  emit("agent.thinking", {
    text: `The repository has ${fileList.length} tracked files. I should inspect the existing layout before deciding what to change.`,
  });
  emit("agent.message", {
    text: `Working in \`${ctx.branch}\`. The repository has ${fileList.length} tracked files. Objective: ${objective}`,
  });

  await pause(400);
  progress("Planning the change");

  const isResearch = /research|investigate|explore|analyse|analyze/i.test(title + " " + objective);
  emit("agent.thinking", {
    text: isResearch
      ? "This is a research task, so the deliverable is a summary rather than code changes."
      : "I'll add the smallest implementation that covers the objective, with a focused test to prove it.",
  });

  const noteBody = [
    `# ${title}`,
    "",
    `**Objective:** ${objective}`,
    `**Branch:** \`${ctx.branch}\``,
    `**Adapter:** scripted (deterministic)`,
    "",
    "## Plan",
    isResearch
      ? "1. Survey the repository\n2. Summarise findings\n3. Record follow-up work"
      : `1. Survey the repository\n2. Add \`src/features/${slug}.js\`\n3. Add \`test/${slug}.test.js\`\n4. Run the test suite\n5. Commit`,
    "",
  ].join("\n");

  const notePath = `docs/agent-notes/${slug}.md`;
  await mkdir(path.join(worktree, path.dirname(notePath)), { recursive: true });
  await writeFile(path.join(worktree, notePath), noteBody, "utf8");
  emit("file.changed", { path: notePath, additions: countLines(noteBody), deletions: 0 });

  await pause(500);
  progress("Writing the change");

  const written: string[] = [notePath];

  if (!isResearch) {
    const moduleSrc = `// ${title}
//
// Added by an agent run to exercise the execution pipeline.

export function ${fnName}(value) {
  if (typeof value !== "string") return value;
  return value.trim();
}
`;
    const testSrc = `import test from "node:test";
import assert from "node:assert/strict";
import { ${fnName} } from "../src/features/${slug}.js";

test("${title} trims strings", () => {
  assert.equal(${fnName}("  padded  "), "padded");
});

test("${title} passes non-strings through", () => {
  assert.equal(${fnName}(42), 42);
});
`;
    const modulePath = `src/features/${slug}.js`;
    await mkdir(path.join(worktree, "src/features"), { recursive: true });
    await writeFile(path.join(worktree, modulePath), moduleSrc, "utf8");
    // Not every repository has a test/ directory; create it rather than assuming
    // the demo repo's layout.
    await mkdir(path.join(worktree, "test"), { recursive: true });
    await writeFile(path.join(worktree, `test/${slug}.test.js`), testSrc, "utf8");
    written.push(modulePath, `test/${slug}.test.js`);

    emit("tool.call", { name: "file.write", args: { path: modulePath }, ok: true, output: "" });
    emit("file.changed", { path: modulePath, additions: countLines(moduleSrc), deletions: 0 });
    emit("file.changed", { path: `test/${slug}.test.js`, additions: countLines(testSrc), deletions: 0 });
  }

  await pause(300);
  progress("Running the test suite");

  let testOutput = "";
  let failed = false;
  try {
    const res = await run("node", ["--test", "--test-reporter=tap"], {
      cwd: worktree,
      maxBuffer: 16 * 1024 * 1024,
    });
    testOutput = res.stdout;
  } catch (err: any) {
    failed = true;
    testOutput = `${err.stdout ?? ""}\n${err.stderr ?? ""}`;
  }

  for (const line of testOutput.split("\n")) {
    const match = /^(ok|not ok)\s+\d+\s+-\s+(.*)$/.exec(line.trim());
    if (!match) continue;
    emit("test.result", {
      name: match[2].trim(),
      status: match[1] === "ok" ? "passed" : "failed",
      detail: "",
    });
  }

  if (!failed && !/^ok /m.test(testOutput)) {
    emit("test.result", { name: "node --test", status: "passed", detail: "" });
  }

  emit("tool.call", {
    name: "node --test",
    args: { reporter: "tap" },
    ok: !failed,
    output: testOutput.split("\n").slice(-25).join("\n"),
  });

  await pause(250);
  progress("Committing");

  const message = failed ? `WIP: ${title}` : `${title}`;
  // Attachments live under `.autopilot/` and are input, not agent work.
  await git(worktree, "add", "-A", "--", ".", ":(exclude).autopilot");
  const status = await git(worktree, "status", "--porcelain", "--", ".", ":(exclude).autopilot");
  if (!status) throw new Error("agent produced no changes");

  await git(worktree, "commit", "-m", message);
  const sha = await git(worktree, "rev-parse", "HEAD");

  const numstat = await git(worktree, "show", "--numstat", "--format=", "HEAD");
  for (const line of numstat.split("\n").filter(Boolean)) {
    const [add, del, file] = line.split("\t");
    emit("file.changed", {
      path: file ?? "",
      additions: Number(add) || 0,
      deletions: Number(del) || 0,
    });
  }

  emit("git.commit", { sha, subject: message, branch: ctx.branch });

  if (failed) {
    throw new Error(`test suite failed:\n${testOutput.split("\n").slice(-15).join("\n")}`);
  }

  // The scripted harness is the platform's deterministic stand-in for an agent,
  // so it demonstrates the same pull-request tool a real harness gets. Failure
  // to record the copy is not a run failure: the platform still opens the PR
  // from its own defaults.
  const openChangeUrl = ctx.tools?.openChangeUrl;
  if (openChangeUrl) {
    const response = await fetch(openChangeUrl, {
      method: "POST",
      headers: { authorization: `Bearer ${ctx.tools!.token}`, "content-type": "application/json" },
      body: JSON.stringify({
        title: title,
        body: `## ${title}\n\n${objective}\n\nDeterministic scripted run on \`${ctx.branch}\`.`,
      }),
    }).catch(() => null);
    if (response?.ok) {
      emit("run.progress", { message: "Recorded pull request title and description" });
    } else {
      const detail = response ? `HTTP ${response.status}` : "control plane unreachable";
      emit("agent.message", { text: `Could not record pull request details (${detail}); the platform will use its defaults.` });
    }
  }

  const inserted = numstat.split("\n").filter(Boolean).length;
  return {
    summary: `Changed ${inserted} files on \`${ctx.branch}\` and committed ${sha.slice(0, 7)}.`,
  };
};
