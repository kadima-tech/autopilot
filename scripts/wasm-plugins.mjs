// Build the WebAssembly plugins in this repository: each example's server
// half (examples/plugins/*/server) into `<example>/server.wasm`, the file its
// manifest names, and the runner's test probe.
//
//   node scripts/wasm-plugins.mjs
//
// Needs the wasm32-wasip2 target. A checkout with a project-local rustup in
// `.toolchains/` (gitignored) uses it; otherwise `cargo` on PATH must have the
// target installed (`rustup target add wasm32-wasip2`).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const repoRoot = path.resolve(import.meta.dirname, "..");

/** The repository root of the main checkout: a worktree shares its `.toolchains/`. */
function mainRoot() {
  const common = execFileSync("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], { cwd: repoRoot }).toString().trim();
  return path.dirname(common);
}

/**
 * The cargo to run and its environment: the project-local toolchain when
 * there is one (called by its path, so a system cargo earlier on PATH is not
 * picked), so a system Rust without the target still builds these.
 */
function toolchain() {
  const local = [repoRoot, mainRoot()].map((root) => path.join(root, ".toolchains")).find((dir) => fs.existsSync(path.join(dir, "cargo/bin/cargo")));
  if (!local) return { cargo: "cargo", env: process.env };
  const env = { ...process.env, RUSTUP_HOME: path.join(local, "rustup"), CARGO_HOME: path.join(local, "cargo") };
  env.PATH = `${path.join(local, "cargo/bin")}${path.delimiter}${process.env.PATH}`;
  return { cargo: path.join(local, "cargo/bin/cargo"), env };
}

/** Each crate to build, and where its component goes. */
function plugins() {
  const examples = path.join(repoRoot, "examples/plugins");
  const found = fs
    .readdirSync(examples)
    .filter((name) => fs.existsSync(path.join(examples, name, "server/Cargo.toml")))
    .map((name) => ({ crate: path.join(examples, name, "server"), out: path.join(examples, name, "server.wasm") }));
  const probe = path.join(repoRoot, "apps/plugin-runner/tests/probe");
  return [...found, { crate: probe, out: path.join(probe, "probe.wasm") }];
}

const target = process.env.CARGO_TARGET_DIR ? path.join(process.env.CARGO_TARGET_DIR, "wasm-plugins") : path.join(repoRoot, "target/wasm-plugins");
const { cargo, env } = toolchain();
for (const plugin of plugins()) {
  execFileSync(cargo, ["build", "--release", "--target", "wasm32-wasip2", "--target-dir", target], { cwd: plugin.crate, env, stdio: "inherit" });
  const name = JSON.parse(execFileSync(cargo, ["metadata", "--no-deps", "--format-version", "1"], { cwd: plugin.crate, env })).packages[0].name;
  fs.copyFileSync(path.join(target, "wasm32-wasip2/release", `${name.replaceAll("-", "_")}.wasm`), plugin.out);
  console.log(`built ${path.relative(repoRoot, plugin.out)}`);
}
