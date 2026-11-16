// The worker's half. It runs inside the worker process, which is why the
// manifest asks for "worker:execute" and installing it needs that approved.
import { execFile } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { echo } from "./definition.mjs";

const run = promisify(execFile);

/** Drives one run: `ctx` carries the worktree, the composed prompt and `emit` for the event stream. */
async function adapter(ctx) {
  const note = "docs/echo.md";
  const body = `# ${ctx.task.title}\n\n${ctx.task.objective || ctx.task.title}\n`;
  ctx.emit("agent.message", { text: `Echo is writing ${note}.` });
  await mkdir(path.join(ctx.worktree, path.dirname(note)), { recursive: true });
  await writeFile(path.join(ctx.worktree, note), body, "utf8");
  ctx.emit("file.changed", { path: note, additions: body.split("\n").length, deletions: 0 });
  const git = (...args) =>
    run("git", ["-c", "user.name=Echo", "-c", "user.email=echo@localhost", ...args], { cwd: ctx.worktree });
  await git("add", note);
  await git("commit", "--quiet", "-m", `Echo: ${ctx.task.title}`);
  return { summary: `Wrote ${note}.`, reply: `I wrote the task into ${note}.` };
}

export default {
  setup(host) {
    host.harnesses.define(echo);
    // The module's id is the harness's id.
    host.harnesses.module({ id: echo.id, adapter });
  },
};
