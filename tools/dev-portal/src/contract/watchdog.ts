import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import type { Socket } from "node:net";
import { abs } from "../repo";

export interface Watchdog {
  server(pid: number): void;
  dismiss(): void;
  cleanUp(): void;
}

let watchingRunner = false;

/** node:test's own end reaches no test, so a stuck one would keep its server for good. */
function endWithTheRunner(): void {
  if (!process.env.NODE_TEST_CONTEXT || watchingRunner) return;
  watchingRunner = true;
  const runner = process.ppid;
  setInterval(() => {
    if (process.ppid !== runner) process.exit(1);
  }, 500).unref();
}

/** Starts a process that outlives this one: once this one is gone, however it ended, it stops the server and its Postgres and deletes `folder`. */
export function watchOver(folder: string): Watchdog {
  endWithTheRunner();
  const child = spawn("/bin/sh", ["-c", readFileSync(abs("scripts/stop-with-test.sh"), "utf8")], {
    cwd: "/",
    detached: true,
    env: { PATH: process.env.PATH ?? "", FOLDER: folder },
    stdio: ["pipe", "ignore", "ignore"],
  });
  child.unref();
  const pipe = child.stdin as Socket;
  pipe.unref();
  return {
    server: (pid) => void pipe.write(`server ${pid}\n`),
    dismiss: () => void pipe.end("closed\n"),
    cleanUp: () => void pipe.end(),
  };
}
