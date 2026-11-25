import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { acquireDataDirLock } from "../db";

/**
 * PGlite is an embedded instance with no cross-process locking. Two Autopilot
 * processes over one data directory corrupt each other, and the symptom is an
 * opaque WASM abort — so the second one has to be refused with a reason.
 */
async function dir(): Promise<string> {
  return mkdtemp(path.join(tmpdir(), "autopilot-lock-"));
}

test("a free data directory is claimed and released", async () => {
  const root = await dir();
  const release = await acquireDataDirLock(root);

  const lock = await readFile(path.join(root, "autopilot.lock"), "utf8");
  assert.equal(Number(lock.trim().split(/\s+/)[0]), process.pid, "the lock names this process");

  await release();
  await assert.rejects(readFile(path.join(root, "autopilot.lock"), "utf8"), "the lock is removed on release");
  await rm(root, { recursive: true, force: true });
});

test("a live owner is refused, with the pid in the message", async () => {
  const root = await dir();
  // pid 1 is always alive on a Unix host, and is not this process.
  await writeFile(path.join(root, "autopilot.lock"), "1 2026-01-01T00:00:00.000Z\n", "utf8");

  await assert.rejects(
    () => acquireDataDirLock(root),
    (err: Error) => /pid 1/.test(err.message) && /corrupt/i.test(err.message),
  );
  await rm(root, { recursive: true, force: true });
});

test("a stale lock from a dead process is taken over", async () => {
  const root = await dir();
  await writeFile(path.join(root, "autopilot.lock"), "999999 2026-01-01T00:00:00.000Z\n", "utf8");

  const release = await acquireDataDirLock(root);
  const lock = await readFile(path.join(root, "autopilot.lock"), "utf8");
  assert.equal(Number(lock.trim().split(/\s+/)[0]), process.pid, "the stale lock is replaced");

  await release();
  await rm(root, { recursive: true, force: true });
});

test("an unreadable lock file does not block boot", async () => {
  const root = await dir();
  await writeFile(path.join(root, "autopilot.lock"), "not a pid\n", "utf8");

  const release = await acquireDataDirLock(root);
  await release();
  await rm(root, { recursive: true, force: true });
});

test("processes racing for one stale lock produce exactly one owner", async () => {
  const root = await dir();
  await writeFile(path.join(root, "autopilot.lock"), "999999 2026-01-01T00:00:00.000Z\n", "utf8");
  const dbModule = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../db/index.ts");
  const script = `
    const { acquireDataDirLock } = await import(${JSON.stringify(dbModule)});
    try {
      await acquireDataDirLock(${JSON.stringify(root)});
      console.log("won");
      // Hold the lock until every racer has answered; the test ends this process.
      setInterval(() => {}, 60_000);
    } catch {
      console.log("lost");
    }
  `;
  const racers = Array.from({ length: 4 }, () =>
    new Promise<{ child: ReturnType<typeof spawn>; answer: string }>((resolve) => {
      const child = spawn(process.execPath, ["--import", "tsx", "--input-type=module", "-e", script]);
      let out = "";
      child.stdout.on("data", (chunk) => (out += chunk));
      const answered = setInterval(() => {
        if (!out.includes("\n")) return;
        clearInterval(answered);
        resolve({ child, answer: out.trim() });
      }, 20);
      child.on("exit", () => {
        clearInterval(answered);
        resolve({ child, answer: out.trim() });
      });
    }),
  );
  const answers = await Promise.all(racers);
  for (const { child } of answers) child.kill();
  const results = answers.map((a) => a.answer);
  assert.equal(results.filter((r) => r === "won").length, 1, `results: ${results.join(", ")}`);
  await rm(root, { recursive: true, force: true });
});
