// Keep the running development app off the checkout's volume.
//
// `pnpm native` builds `target/<profile>/Autopilot.app` in the checkout and
// used to launch that bundle directly. When the checkout is on an external
// drive that drops out, the running process still has its executable and
// bundle resources mapped from a volume that has gone away; macOS can leave
// it spinning in page faults instead of failing cleanly.
//
// The app's mutable state already lives in the support directory on the
// internal disk (`local_plugins::support_dir`). This module moves the
// executable there too, but only when the build and the support directory are
// on different filesystems. A checkout that is already on the internal disk
// keeps launching its build directly, so the common case pays no copy.
//
// A copy failure is not fatal: the launcher falls back to the build and says
// so, because a working app on the external drive is better than no app.
import fs from "node:fs";
import path from "node:path";

/** The executable inside the development bundle. */
export const BUNDLE_EXECUTABLE = "autopilot-engineering";

/** The app executable inside an `.app` bundle. */
export function appExecutable(app) {
  return path.join(app, "Contents", "MacOS", BUNDLE_EXECUTABLE);
}

/** Where a checkout's build is staged: beside the app's own state. */
export function localAppBundle(supportDir) {
  return path.join(supportDir, "app", "Autopilot.app");
}

/** Whether the build needs a copy to stop depending on its own volume. */
export function shouldStage(buildDevice, supportDevice) {
  return buildDevice !== supportDevice;
}

/** Copy an `.app` to `destination`, replacing a previous copy, and return its executable. */
export function copyAppBundle(source, destination) {
  const temporary = `${destination}.${process.pid}.tmp`;
  try {
    fs.rmSync(temporary, { recursive: true, force: true });
    fs.cpSync(source, temporary, { recursive: true, preserveTimestamps: true });
    fs.rmSync(destination, { recursive: true, force: true });
    fs.renameSync(temporary, destination);
    const executable = appExecutable(destination);
    fs.chmodSync(executable, 0o755);
    return executable;
  } finally {
    fs.rmSync(temporary, { recursive: true, force: true });
  }
}

/**
 * Launch `source` from the app's support directory when it is on another
 * filesystem, else launch it in place. `deviceOf` is injectable so the
 * decision can be tested without two real mounts.
 *
 * Returns the bundle directory and executable to use, and whether it was
 * staged. Never throws for a copy problem: it logs and falls back to the
 * build.
 */
export function stageAppBundle(source, destination, { log = () => {}, deviceOf = (file) => fs.statSync(file).dev } = {}) {
  try {
    fs.mkdirSync(path.dirname(destination), { recursive: true });
    if (!shouldStage(deviceOf(source), deviceOf(path.dirname(destination)))) {
      return { bundle: source, executable: appExecutable(source), staged: false };
    }
    const executable = copyAppBundle(source, destination);
    log(`running the app from ${destination} so the checkout volume can disappear without taking it down`);
    return { bundle: destination, executable, staged: true };
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    log(`could not copy the app to the internal disk (${detail}); running it from ${source}`);
    return { bundle: source, executable: appExecutable(source), staged: false };
  }
}
