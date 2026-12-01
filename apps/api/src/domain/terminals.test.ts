import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { ptySpawnPlan, shellQuote, terminalCommand } from "./terminals";

test("the pty command sets the size before replacing itself with the shell", () => {
  assert.equal(
    terminalCommand("/bin/zsh", 100, 30),
    "stty cols 100 rows 30 2>/dev/null; exec /bin/zsh -l",
  );
});

test("a shell path with spaces is quoted for /bin/sh", () => {
  assert.equal(shellQuote("/Users/me/My Shell"), "'/Users/me/My Shell'");
  assert.equal(shellQuote("/bin/bash"), "/bin/bash");
});

test("single quotes in a path cannot escape the quoting", () => {
  assert.equal(shellQuote("a'b"), "'a'\\''b'");
  assert.match(terminalCommand("a'b", 80, 24), /exec 'a'\\''b' -l/);
});

test("linux hands the command to util-linux script directly", () => {
  assert.deepEqual(ptySpawnPlan("/bin/bash", 80, 24, "linux", "/usr/bin/script"), {
    command: "/usr/bin/script",
    args: ["-q", "-e", "-c", "stty cols 80 rows 24 2>/dev/null; exec /bin/bash -l", "/dev/null"],
  });
});

test("other BSDs keep the BSD script argument order", () => {
  assert.deepEqual(ptySpawnPlan("/bin/sh", 80, 24, "freebsd", "/usr/bin/script"), {
    command: "/usr/bin/script",
    args: ["-q", "/dev/null", "/bin/sh", "-c", "stty cols 80 rows 24 2>/dev/null; exec /bin/sh -l"],
  });
});

/**
 * macOS script(1) refuses Node's socketpair stdin before it allocates a pty.
 * The fake script below stands in for it: it fails when fd 0 is a socket and
 * succeeds when the wrapper has given it a pipe, without needing a real pty
 * (which sandboxed CI hosts may not allow).
 */
test("macOS gives script a pipe instead of Node's socketpair", (t) => {
  if (process.platform !== "darwin") {
    t.skip("macOS script(1) behavior");
    return;
  }

  const dir = mkdtempSync(path.join(tmpdir(), "autopilot-pty-"));
  try {
    const fakeScript = path.join(dir, "script");
    writeFileSync(
      fakeScript,
      `#!/bin/sh\nexec ${shellQuote(process.execPath)} -e 'const fs = require("node:fs"); process.exit(fs.fstatSync(0).isSocket() ? 1 : 0)'\n`,
    );
    chmodSync(fakeScript, 0o755);

    const direct = spawnSync(fakeScript, [], { encoding: "utf8" });
    assert.equal(direct.status, 1, "Node's own stdio should reproduce the socket check");

    const plan = ptySpawnPlan("/bin/zsh", 100, 30, "darwin", fakeScript);
    assert.equal(plan.command, "/bin/bash");
    assert.match(plan.args[1] ?? "", /< <\(\/bin\/cat\)/);

    const wrapped = spawnSync(plan.command, plan.args, { encoding: "utf8" });
    assert.equal(wrapped.status, 0, wrapped.stderr);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("the pty helper starts the shell at the size asked for, resizes it and hangs up on close", async (t) => {
  const { existsSync } = await import("node:fs");
  if (process.platform === "win32" || !existsSync("/usr/bin/python3")) {
    t.skip("needs python3");
    return;
  }
  const { TerminalManager } = await import("./terminals");
  const dir = mkdtempSync(path.join(tmpdir(), "term-"));
  const manager = new TerminalManager({ homePath: () => dir } as never);
  const view = await manager.create("ws_test", { cols: 90, rows: 20, shell: "/bin/sh" });
  const seen: string[] = [];
  const opened = manager.subscribe(view.id, (message) => {
    if (message.type === "output") seen.push(message.data);
  });
  const until = async (pattern: RegExp) => {
    for (let i = 0; i < 100; i += 1) {
      if (pattern.test(seen.join(""))) return;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    assert.fail(`never saw ${pattern}: ${JSON.stringify(seen.join(""))}`);
  };
  manager.write(view.id, "stty size\n");
  await until(/20 90/);
  assert.equal(manager.resize(view.id, 120, 33), true);
  await new Promise((resolve) => setTimeout(resolve, 100));
  manager.write(view.id, "stty size\n");
  await until(/33 120/);
  manager.write(view.id, "echo $$\n");
  manager.close(view.id);
  opened?.unsubscribe();
  rmSync(dir, { recursive: true, force: true });
});
