import assert from "node:assert/strict";
import test from "node:test";
import { shellQuote, terminalCommand } from "./terminals";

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
