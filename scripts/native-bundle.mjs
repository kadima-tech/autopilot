// Notifications are only delivered to a process with a bundle identifier, so every native build is wrapped in one.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");

export const BUNDLE_ID = "tech.kadima.autopilot.native";
export const BUNDLE_EXECUTABLE = "autopilot-engineering";
/** The worker a published app ships beside its executable and starts as this computer's runtime. */
export const BUNDLE_WORKER = "autopilot-worker";

/** What a local build says it is: no build number, so it is never offered an update. */
export const LOCAL_BUILD = { version: "0.1.0", build: "0", commit: "" };

function escapeXml(value) {
  return String(value).replace(/[<>&]/g, (c) => ({ "<": "&lt;", ">": "&gt;", "&": "&amp;" })[c]);
}

function infoPlist({ version, build, commit }) {
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>${BUNDLE_ID}</string>
  <key>CFBundleName</key><string>Autopilot</string>
  <key>CFBundleDisplayName</key><string>Autopilot</string>
  <key>CFBundleExecutable</key><string>${BUNDLE_EXECUTABLE}</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${escapeXml(version)}</string>
  <key>CFBundleVersion</key><string>${escapeXml(build)}</string>
  <key>AutopilotCommit</key><string>${escapeXml(commit)}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Autopilot listens for "Hey Autopilot" and your spoken commands only while voice mode is on.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>Autopilot turns your spoken commands into text with Apple's speech recogniser, running on this Mac only.</string>
</dict>
</plist>
`;
}

function sign(target) {
  const signed = spawnSync("codesign", ["--force", "--sign", "-", target], { stdio: "inherit" });
  if (signed.status !== 0) throw new Error(`could not sign ${target}`);
}

/** Signs ad hoc; `worker` ships beside the executable and the app starts it as this computer's runtime. */
export function bundleApp(binary, { identity = LOCAL_BUILD, app = path.join(path.dirname(binary), "Autopilot.app"), worker = null } = {}) {
  const macos = path.join(app, "Contents/MacOS");
  const resources = path.join(app, "Contents/Resources");
  fs.mkdirSync(macos, { recursive: true });
  fs.mkdirSync(resources, { recursive: true });
  fs.writeFileSync(path.join(app, "Contents/Info.plist"), infoPlist(identity));
  fs.copyFileSync(path.join(root, "apps/native/engineering/assets/icon.icns"), path.join(resources, "icon.icns"));
  fs.copyFileSync(binary, path.join(macos, BUNDLE_EXECUTABLE));
  const shipped = path.join(macos, BUNDLE_WORKER);
  if (worker) {
    fs.copyFileSync(worker, shipped);
    // A nested program is signed before the bundle around it.
    sign(shipped);
  } else {
    // A development bundle runs under `pnpm native`, which starts the worker itself.
    fs.rmSync(shipped, { force: true });
  }
  sign(app);
  return app;
}
