#!/usr/bin/env node
/*
 * Type-check and lint the worker for Windows (x86_64-pc-windows-msvc) from a
 * macOS or Linux machine:
 *
 *   pnpm worker:check-windows
 *
 * It runs `cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D
 * warnings` over the worker crates and the platform crate, so code that only
 * Windows compiles (`cfg(windows)`) is checked and Unix-only code does not
 * leave Windows warnings behind. It does not link: that needs MSVC, which
 * the `worker-windows` CI job (deploy/windows/worker-windows.ci.yml) has.
 *
 * The one C dependency, `ring` (TLS), compiles a few C files in its build
 * script. Without the Windows SDK they are compiled by the system clang
 * against minimal stub headers, and the archive is an empty file: a type
 * check never links it.
 *
 * Needs rustup with the target (`rustup target add x86_64-pc-windows-msvc`)
 * and clang on PATH (Xcode's on macOS).
 */

import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

const TARGET = "x86_64-pc-windows-msvc";
const ENV_TARGET = TARGET.replaceAll("-", "_");
const root = path.resolve(import.meta.dirname, "..");

function fail(message) {
  console.error(`[worker:check-windows] ${message}`);
  process.exit(1);
}

if (process.platform === "win32") fail("run `cargo clippy -p autopilot-worker` directly on Windows; this script is for macOS and Linux");

let installed = "";
try {
  installed = execFileSync("rustup", ["target", "list", "--installed"], { encoding: "utf8" });
} catch {
  fail("rustup is not on PATH; install it from https://rustup.rs (a Homebrew Rust has no Windows target)");
}
if (!installed.split("\n").includes(TARGET)) fail(`the ${TARGET} target is missing: rustup target add ${TARGET}`);
const clang = spawnSync("clang", ["--version"], { encoding: "utf8" });
if (clang.status !== 0) fail("clang is not on PATH (macOS: xcode-select --install; Linux: install clang)");

const stubs = mkdtempSync(path.join(os.tmpdir(), "autopilot-wincc-"));
try {
  const include = path.join(stubs, "include");
  mkdirSync(include);
  writeFileSync(path.join(include, "assert.h"), "#pragma once\n#define assert(x) ((void)0)\n");
  writeFileSync(
    path.join(include, "string.h"),
    "#pragma once\n#include <stddef.h>\nvoid *memcpy(void *, const void *, size_t);\nvoid *memset(void *, int, size_t);\nint memcmp(const void *, const void *, size_t);\nvoid *memmove(void *, const void *, size_t);\n",
  );
  writeFileSync(
    path.join(include, "stdlib.h"),
    "#pragma once\n#include <stddef.h>\nunsigned long _byteswap_ulong(unsigned long);\nunsigned long long _byteswap_uint64(unsigned long long);\nunsigned short _byteswap_ushort(unsigned short);\n",
  );
  const cc = path.join(stubs, "cc.sh");
  writeFileSync(cc, `#!/bin/sh\nexec clang --target=${TARGET} -ffreestanding -isystem '${include}' "$@"\n`);
  // cc-rs calls the archiver like lib.exe (-out:FILE); an empty archive is enough for a check.
  const ar = path.join(stubs, "ar.sh");
  writeFileSync(ar, '#!/bin/sh\nfor a in "$@"; do case "$a" in -out:*) : > "${a#-out:}";; esac; done\n');
  chmodSync(cc, 0o755);
  chmodSync(ar, 0o755);

  const args = ["run", "stable", "cargo", "clippy", "-p", "autopilot-worker*", "-p", "autopilot-platform", "--target", TARGET, "--all-targets", "--", "-D", "warnings"];
  console.log(`[worker:check-windows] rustup ${args.join(" ")}`);
  const result = spawnSync("rustup", args, {
    cwd: root,
    stdio: "inherit",
    env: { ...process.env, [`CC_${ENV_TARGET}`]: cc, [`AR_${ENV_TARGET}`]: ar },
  });
  process.exitCode = result.status ?? 1;
} finally {
  rmSync(stubs, { recursive: true, force: true });
}
