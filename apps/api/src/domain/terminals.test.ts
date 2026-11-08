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
