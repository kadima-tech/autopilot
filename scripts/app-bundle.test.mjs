import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { appExecutable, copyAppBundle, localAppBundle, shouldStage, stageAppBundle } from "./app-bundle.mjs";

function scratch() {
  return fs.mkdtempSync(path.join(os.tmpdir(), "autopilot-app-bundle-"));
}

function makeApp(root, marker) {
  const app = path.join(root, "Autopilot.app");
  const executable = appExecutable(app);
  fs.mkdirSync(path.dirname(executable), { recursive: true });
  fs.mkdirSync(path.join(app, "Contents", "Resources"), { recursive: true });
  fs.writeFileSync(executable, marker);
  fs.chmodSync(executable, 0o755);
  fs.writeFileSync(path.join(app, "Contents", "Info.plist"), "<plist/>");
  fs.writeFileSync(path.join(app, "Contents", "Resources", "icon.icns"), "icon");
  return app;
}

test("a bundle is staged only when the support directory is on another filesystem", () => {
  assert.equal(shouldStage(42, 42), false);
  assert.equal(shouldStage(42, 7), true);
});

test("the staged bundle lives under the app's support directory", () => {
  assert.equal(localAppBundle("/support"), path.join("/support", "app", "Autopilot.app"));
});

test("copying the bundle keeps the executable and replaces an older copy", () => {
  const root = scratch();
  try {
    const source = makeApp(path.join(root, "source"), "new binary");
    const destination = localAppBundle(path.join(root, "support"));
    fs.mkdirSync(destination, { recursive: true });
    fs.writeFileSync(path.join(destination, "stale"), "old");

    const executable = copyAppBundle(source, destination);

    assert.equal(executable, appExecutable(destination));
    assert.equal(fs.readFileSync(executable, "utf8"), "new binary");
    assert.equal(fs.statSync(executable).mode & 0o777, 0o755);
    assert.equal(fs.readFileSync(path.join(destination, "Contents", "Info.plist"), "utf8"), "<plist/>");
    assert.equal(fs.readFileSync(path.join(destination, "Contents", "Resources", "icon.icns"), "utf8"), "icon");
    assert.equal(fs.existsSync(path.join(destination, "stale")), false, "the old copy is gone");
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("staging returns the build untouched when it is already on the support filesystem", () => {
  const root = scratch();
  try {
    const source = makeApp(path.join(root, "source"), "same disk");
    const destination = localAppBundle(path.join(root, "support"));

    const staged = stageAppBundle(source, destination, { deviceOf: () => 9 });

    assert.equal(staged.staged, false);
    assert.equal(staged.bundle, source);
    assert.equal(staged.executable, appExecutable(source));
    assert.equal(fs.existsSync(destination), false);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("staging copies the build onto the support filesystem", () => {
  const root = scratch();
  try {
    const source = makeApp(path.join(root, "source"), "external build");
    const destination = localAppBundle(path.join(root, "support"));
    const logs = [];

    const staged = stageAppBundle(source, destination, {
      deviceOf: (file) => (file === source ? 1 : 2),
      log: (message) => logs.push(message),
    });

    assert.equal(staged.staged, true);
    assert.equal(staged.bundle, destination);
    assert.equal(fs.readFileSync(staged.executable, "utf8"), "external build");
    assert.match(logs.join("\n"), /running the app from/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("a copy failure falls back to the build and says why", () => {
  const root = scratch();
  try {
    const missing = path.join(root, "missing", "Autopilot.app");
    const destination = localAppBundle(path.join(root, "support"));
    const logs = [];

    const staged = stageAppBundle(missing, destination, {
      deviceOf: (file) => (file === missing ? 1 : 2),
      log: (message) => logs.push(message),
    });

    assert.equal(staged.staged, false);
    assert.equal(staged.bundle, missing);
    assert.equal(staged.executable, appExecutable(missing));
    assert.match(logs.join("\n"), /could not copy the app/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
