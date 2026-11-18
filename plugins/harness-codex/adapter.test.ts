import assert from "node:assert/strict";
import test from "node:test";
import { codexArgs } from "./adapter";
import { appServerArgs } from "./codex-app-server";

const base = {
  resumeSessionId: null,
  worktree: "/tmp/worktree",
  sandbox: "workspace-write",
  model: null,
  images: [],
  extra: [],
  prompt: "do the thing",
};

test("a fresh run passes the worktree and sandbox to `exec`", () => {
  const args = codexArgs(base);

  assert.equal(args[0], "exec");
  assert.equal(args[1], "--json");
  assert.ok(!args.includes("resume"));
  assert.ok(args.includes("-C") && args.includes("/tmp/worktree"), "exec accepts -C");
  assert.ok(args.includes("-s") && args.includes("workspace-write"), "exec accepts -s");
});

/**
 * Regression: `codex exec resume` rejects `-C` and `-s` with
 * "error: unexpected argument '-C' found", so a timed-out Codex session could
 * never be continued.
 */
test("a resumed run omits the flags `exec resume` does not accept", () => {
  const args = codexArgs({ ...base, resumeSessionId: "thread-123" });

  assert.deepEqual(args.slice(0, 3), ["exec", "resume", "thread-123"]);
  assert.ok(!args.includes("-C"), "resume has no -C");
  assert.ok(!args.includes("-s"), "resume has no -s");
  assert.ok(!args.includes("/tmp/worktree"), "the worktree is not passed as -C");
  assert.ok(args.includes(`sandbox_mode="workspace-write"`), "the sandbox travels as configuration");
});

test("a resumed run at full access uses the bypass flag", () => {
  const args = codexArgs({ ...base, resumeSessionId: "thread-123", sandbox: "danger-full-access" });

  assert.ok(args.includes("--dangerously-bypass-approvals-and-sandbox"));
  assert.ok(!args.some((arg) => arg.includes("sandbox_mode")), "no sandbox config alongside the bypass");
});

test("model, images, extra flags and the prompt all land after the subcommand", () => {
  const args = codexArgs({
    ...base,
    resumeSessionId: "thread-123",
    model: "gpt-5-codex",
    images: ["/tmp/shot.png"],
    extra: ["--foo"],
  });

  assert.ok(args.join(" ").includes("-m gpt-5-codex"));
  assert.ok(args.join(" ").includes("--image /tmp/shot.png"));
  assert.equal(args.at(-2), "--foo");
  assert.equal(args.at(-1), base.prompt);
});

const NETWORK = "sandbox_workspace_write.network_access=true";

test("the workspace sandbox is given network access, so the run can reach its tools", () => {
  for (const args of [codexArgs(base), codexArgs({ ...base, resumeSessionId: "thread-123" }), appServerArgs("workspace-write")]) {
    assert.equal(args[args.indexOf(NETWORK) - 1], "-c", args.join(" "));
  }
  assert.equal(codexArgs(base).at(-1), base.prompt, "the prompt stays last");
  assert.deepEqual(appServerArgs("workspace-write").slice(-2), ["--listen", "stdio://"]);
});

test("the other sandboxes are left as they are", () => {
  for (const sandbox of ["read-only", "danger-full-access"]) {
    assert.ok(!codexArgs({ ...base, sandbox }).includes(NETWORK));
    assert.deepEqual(appServerArgs(sandbox), ["app-server", "--listen", "stdio://"]);
  }
});

test("the toolchain home is a writable root of the workspace-write sandbox, and only of it", () => {
  const roots = ["/repo/.git/autopilot/toolchains"];
  const config = `sandbox_workspace_write.writable_roots=${JSON.stringify(roots)}`;
  assert.ok(codexArgs({ ...base, writableRoots: roots }).includes(config));
  assert.ok(appServerArgs("workspace-write", roots).includes(config));
  assert.ok(!codexArgs({ ...base, sandbox: "danger-full-access", writableRoots: roots }).includes(config));
  assert.ok(!codexArgs(base).some((arg) => arg.includes("writable_roots")));
});
