import assert from "node:assert/strict";
import test from "node:test";
import {
  ansiColor,
  clampTerminalSize,
  keyToBytes,
  lineRuns,
  lineText,
  TerminalScreen,
} from "../src/lib/terminal";

function key(key: string, overrides: Partial<Parameters<typeof keyToBytes>[0]> = {}) {
  return keyToBytes({ key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...overrides });
}

test("carriage return rewrites the current line instead of appending", () => {
  const screen = new TerminalScreen(20, 4);
  screen.feed("working...\r\x1b[Kdone\r\n");

  assert.equal(lineText(screen.allLines()[0]!), "done");
});

test("a line feed at the bottom scrolls the top line into scrollback", () => {
  const screen = new TerminalScreen(20, 6);
  screen.feed("one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\n");

  assert.deepEqual(
    screen.scrollback.map((line) => lineText(line)),
    ["one", "two"],
  );
});

test("SGR colour becomes a styled run and a reset returns to default", () => {
  const screen = new TerminalScreen(40, 4);
  screen.feed("\x1b[31mred\x1b[0m plain\r\n");

  const runs = lineRuns(screen.allLines()[0]!);
  assert.equal(runs[0]?.text, "red");
  assert.equal(runs[0]?.style.fg, "#ff6b6b");
  assert.equal(runs[1]?.text, " plain");
  assert.equal(runs[1]?.style.fg, null);
});

test("cursor addressing overwrites cells in place", () => {
  const screen = new TerminalScreen(20, 4);
  screen.feed("hello\x1b[1;1Hworld");

  assert.equal(lineText(screen.allLines()[0]!), "world");
});

test("extended colours cover the cube and the grayscale ramp", () => {
  assert.equal(ansiColor(196), "rgb(255, 0, 0)");
  assert.equal(ansiColor(244), "rgb(128, 128, 128)");
  assert.equal(ansiColor(-1), null);
});

test("keyboard input is translated to the bytes a shell expects", () => {
  assert.equal(key("Enter"), "\r");
  assert.equal(key("Backspace"), "\x7f");
  assert.equal(key("ArrowUp"), "\x1b[A");
  assert.equal(key("Tab", { shiftKey: true }), "\x1b[Z");
  assert.equal(key("c", { ctrlKey: true }), "\x03");
  assert.equal(key("c", { metaKey: true }), null);
  assert.equal(key("a"), null);
});

test("measured sizes are clamped to a usable grid", () => {
  assert.deepEqual(clampTerminalSize(2, 5_000), { cols: 20, rows: 200 });
  assert.deepEqual(clampTerminalSize(Number.NaN, Number.NaN), { cols: 100, rows: 30 });
});
