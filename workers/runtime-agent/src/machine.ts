import { execFile } from "node:child_process";
import { readFile } from "node:fs/promises";
import os from "node:os";
import { promisify } from "node:util";
import { machineIdFromRaw } from "@autopilot/contracts";

const run = promisify(execFile);

/**
 * This machine's identity for Settings: the id that groups this worker with the
 * native app on the same computer, and a name a person recognises.
 *
 * The raw hardware id is hashed (`machineIdFromRaw`) before it leaves the
 * machine. Both lookups fail soft: a worker without them still enrolls, and
 * Settings falls back to the host name.
 */

/** macOS `IOPlatformUUID` from `ioreg`; null when absent. */
export function parseIoregPlatformUuid(output: string): string | null {
  const match = /"IOPlatformUUID"\s*=\s*"([^"]+)"/.exec(output);
  return match?.[1]?.trim() || null;
}

async function rawMachineId(): Promise<string | null> {
  if (process.platform === "darwin") {
    const { stdout } = await run("ioreg", ["-rd1", "-c", "IOPlatformExpertDevice"], { timeout: 5000 });
    return parseIoregPlatformUuid(stdout);
  }
  for (const file of ["/etc/machine-id", "/var/lib/dbus/machine-id"]) {
    const value = (await readFile(file, "utf8").catch(() => "")).trim();
    if (value) return value;
  }
  return null;
}

export async function machineId(): Promise<string | null> {
  const raw = await rawMachineId().catch(() => null);
  return raw ? machineIdFromRaw(raw) : null;
}

/** "Sjaak's MacBook Pro" on macOS; the short host name elsewhere. */
export async function computerName(): Promise<string> {
  if (process.platform === "darwin") {
    const { stdout } = await run("scutil", ["--get", "ComputerName"], { timeout: 5000 }).catch(() => ({ stdout: "" }));
    if (stdout.trim()) return stdout.trim().slice(0, 120);
  }
  return os.hostname().split(".")[0] || os.hostname();
}
