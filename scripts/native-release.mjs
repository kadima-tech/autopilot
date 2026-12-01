// Package a dev build of the native app for macOS: a release build carrying
// its version, build number and commit, wrapped in the app bundle with the
// worker it starts as this computer's runtime, zipped and checksummed, with
// the release notes the in-app updater reads.
// `.github/workflows/native-dev.yml` runs it on the Mac Studio runner for
// every main commit; it runs the same on any Mac.
//
//   node scripts/native-release.mjs --build 42 --commit <sha> [--out target/native-release]
//
// The notes end with the build's facts as JSON after DEV_BUILD_MARKER; the
// GitHub plugin's app-releases.ts is the other end of that format.
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { BUNDLE_EXECUTABLE, BUNDLE_WORKER, bundleApp } from "./native-bundle.mjs";

const DEV_BUILD_MARKER = "<!-- autopilot:dev-build ";
const root = path.resolve(import.meta.dirname, "..");

function option(name, fallback) {
  const args = process.argv.slice(2);
  const at = args.indexOf(`--${name}`);
  if (at >= 0 && args[at + 1]) return args[at + 1];
  if (fallback !== undefined) return fallback;
  throw new Error(`--${name} is required`);
}

function run(command, args, env = process.env) {
  const result = spawnSync(command, args, { cwd: root, stdio: "inherit", env });
  if (result.status !== 0) throw new Error(`${command} ${args.join(" ")} failed`);
}

const build = option("build");
if (!/^[1-9]\d*$/.test(build)) throw new Error(`--build must be a positive whole number, not ${build}`);
const commit = option("commit");
// The version moves forward with the build number, so every main build is newer.
const version = option("version", `0.1.${build}`);
const out = path.resolve(root, option("out", "target/native-release"));
const identity = { version, build, commit };

fs.rmSync(out, { recursive: true, force: true });
fs.mkdirSync(out, { recursive: true });

run("cargo", ["build", "--release", "-p", "autopilot-engineering", "-p", BUNDLE_WORKER], {
  ...process.env,
  AUTOPILOT_APP_VERSION: version,
  AUTOPILOT_APP_BUILD: build,
  AUTOPILOT_COMMIT: commit,
});
// CI keeps its target directory outside the checkout, so builds stay incremental.
const targetDir = path.resolve(root, process.env.CARGO_TARGET_DIR || "target");
const app = bundleApp(path.join(targetDir, "release", BUNDLE_EXECUTABLE), {
  identity,
  app: path.join(out, "Autopilot.app"),
  worker: path.join(targetDir, "release", BUNDLE_WORKER),
});
run("codesign", ["--verify", "--deep", "--strict", app]);

const asset = `Autopilot-${version}-macos-arm64.zip`;
const zip = path.join(out, asset);
// ditto keeps the bundle's symlinks, permissions and signature intact.
run("ditto", ["-c", "-k", "--sequesterRsrc", "--keepParent", app, zip]);
const bytes = fs.readFileSync(zip);
const sha256 = createHash("sha256").update(bytes).digest("hex");
fs.writeFileSync(`${zip}.sha256`, `${sha256}  ${asset}\n`);

const short = commit.slice(0, 7);
const facts = { version, build: Number(build), commit, asset, sha256, size: bytes.length };
const notes = `Development build ${version} (build ${build}) of the Autopilot macOS app, from ${commit}.

This is a **dev build**, not a stable release. It is signed ad hoc, not with a Developer ID, and is **not notarised**: the first time you open a downloaded copy, Control-click Autopilot.app and choose Open (or run \`xattr -dr com.apple.quarantine /Applications/Autopilot.app\`). Updates installed from inside the app need no such step.

SHA-256 of ${asset}: \`${sha256}\`

${DEV_BUILD_MARKER}${JSON.stringify(facts)} -->
`;
fs.writeFileSync(path.join(out, "notes.md"), notes);

const outputs = {
  tag: `dev-${build}`,
  name: `Autopilot dev ${version} (${short})`,
  asset: zip,
  checksum: `${zip}.sha256`,
  notes: path.join(out, "notes.md"),
};
if (process.env.GITHUB_OUTPUT) {
  fs.appendFileSync(
    process.env.GITHUB_OUTPUT,
    Object.entries(outputs)
      .map(([key, value]) => `${key}=${value}\n`)
      .join(""),
  );
}
console.log(JSON.stringify({ ...facts, ...outputs }, null, 2));
