/*
 * Computers: what Settings shows instead of keys.
 *
 * One machine can hold several identities: the native app's client-device key
 * and a worker's runtime key each live in their own secure-store entry. The
 * operator thinks in machines ("my MacBook", "the Mac Studio"), so Settings
 * groups those keys into one computer and acts on all of them at once. The keys
 * stay separate underneath; grouping is display and batching only.
 *
 * Both sides report the same machine id (`machineIdFromRaw` over the OS
 * hardware id), so grouping does not depend on hostnames, which differ between
 * `.local`, `.home` and the bare name. The hostname is the fallback for older
 * clients that do not send a machine id yet.
 */

import { createHash } from "node:crypto";
import type { ClientDeviceApprovalState, VaultDeviceView } from "./vault-settings";

/** What a computer does for this install. */
export type ComputerRole = "app" | "worker";

export interface ComputerView {
  /** Stable grouping key: `machine:<id>`, `host:<name>` or `key:<kind>:<id>`. */
  id: string;
  name: string;
  host: string | null;
  os: string | null;
  arch: string | null;
  roles: ComputerRole[];
  online: boolean;
  lastSeen: string | null;
  /**
   * The state the computer needs attention for: pending if any key waits for
   * approval, approved if any key is approved, otherwise rejected or removed.
   */
  approvalState: ClientDeviceApprovalState;
  /** Harness names a worker on this computer can run right now: installed, and signed in here or through an account. */
  harnesses: string[];
  /** Harnesses a worker here lacks but can install itself (`HarnessSpec.npmPackage` or `installScript`). */
  installable: InstallableHarness[];
  /**
   * Harnesses installed here that cannot run yet: the CLI has no sign-in on
   * this computer and no account in Settings → Accounts covers it. Never in
   * `harnesses`.
   */
  signIn: InstallableHarness[];
  /** Features this install offers that do not work on this computer's OS, with the reason. */
  unavailable: PlatformLimit[];
  /** Every key on this computer, for the Details view and the batch actions. */
  keys: VaultDeviceView[];
}

/** Something that does not work on an operating system, and why. */
export interface PlatformLimit {
  /** Stable key the worker looks a reason up by. */
  id: string;
  /** What Settings calls it. */
  feature: string;
  reason: string;
}

/**
 * Rust's OS names (`std::env::consts::OS`) that differ from `process.platform`:
 * the worker reports the Node spelling, the native app has reported Rust's.
 */
export const PLATFORM_ALIASES: Readonly<Record<string, string>> = {
  macos: "darwin",
  windows: "win32",
};

/** `process.platform` for an OS name in either spelling. */
export function processPlatform(os: string | null | undefined): string {
  const value = (os ?? "").trim();
  return PLATFORM_ALIASES[value] ?? value;
}

/** What Settings calls each `process.platform` a computer reports. */
export const OS_LABELS: Readonly<Record<string, string>> = {
  darwin: "macOS",
  win32: "Windows",
  linux: "Linux",
};

/**
 * What does not work on each OS, keyed by `process.platform`. The worker logs
 * the same reason when it starts without the feature, and Settings lists it
 * on the computer.
 */
export const PLATFORM_LIMITS: Readonly<Record<string, readonly PlatformLimit[]>> = {
  win32: [
    {
      id: "workspace-encryption",
      feature: "Encrypted workspace",
      reason:
        "Windows has no encrypted-volume tool the worker can use (macOS uses hdiutil, Linux gocryptfs), so checkouts are stored unencrypted. Turn on BitLocker for the drive that holds them.",
    },
    {
      id: "openshell",
      feature: "OpenShell sandbox",
      reason:
        "NVIDIA OpenShell publishes no Windows build, so harnesses run with their own sandbox. Use a Linux or Apple Silicon runtime for sandboxed runs.",
    },
  ],
};

/** `Windows` for `win32`; an unknown platform is shown as reported. */
export function osLabel(os: string | null | undefined): string | null {
  const value = processPlatform(os);
  if (!value) return null;
  return OS_LABELS[value] ?? value;
}

/** The limits of a `process.platform`; none for an unknown or absent one. */
export function platformLimits(os: string | null | undefined): PlatformLimit[] {
  return [...(PLATFORM_LIMITS[processPlatform(os)] ?? [])];
}

export interface InstallableHarness {
  harnessId: string;
  name: string;
  /** The worker that would install it. */
  runtimeId: string;
}

/** What one runtime reported about its harnesses, reduced for Settings. */
export interface RuntimeHarnessSummary {
  ready: string[];
  installable: Array<{ harnessId: string; name: string }>;
  /** Installed but signed in neither here nor through an account. */
  signIn?: Array<{ harnessId: string; name: string }>;
}

/** Version prefix so the derivation can change without colliding with old ids. */
const MACHINE_ID_DOMAIN = "autopilot-machine-v1:";

/**
 * Derive the id a machine reports from its raw OS identifier (macOS
 * `IOPlatformUUID`, Linux `/etc/machine-id`). Hashed so the hardware id itself
 * never leaves the machine; the native app implements the same derivation.
 */
export function machineIdFromRaw(raw: string): string | null {
  const normalized = raw.trim().toLowerCase();
  if (!normalized) return null;
  const digest = createHash("sha256").update(`${MACHINE_ID_DOMAIN}${normalized}`).digest("hex");
  return `mach_${digest.slice(0, 20)}`;
}

/** `Sjaaks-MacBook-Pro-2.home` and `sjaaks-macbook-pro-2.local` are one host. */
export function shortHostName(host: string | null | undefined): string | null {
  const value = (host ?? "").trim().toLowerCase();
  if (!value || value === "localhost") return null;
  return value.split(".")[0] || null;
}

/** Names a worker or app chose for itself rather than a person. */
function generatedName(name: string, key: VaultDeviceView): boolean {
  const value = name.trim();
  return !value || value === key.id || value === "This device" || /^runtime-/i.test(value);
}

function computerKey(key: VaultDeviceView): string {
  if (key.machineId) return `machine:${key.machineId}`;
  const host = shortHostName(key.host);
  if (host) return `host:${host}`;
  return `key:${key.kind}:${key.id}`;
}

function summaryState(keys: VaultDeviceView[]): ClientDeviceApprovalState {
  const states = new Set(keys.map((key) => key.approvalState));
  for (const state of ["pending", "approved", "rejected"] as const) {
    if (states.has(state)) return state;
  }
  return "removed";
}

function latest(values: Array<string | null>): string | null {
  return values.filter((value): value is string => Boolean(value)).sort().at(-1) ?? null;
}

/**
 * Group keys into computers.
 *
 * A key without a machine id joins a computer that has one when their short
 * host names match, so an older client still lands with its machine. Workers
 * are listed before app-only computers, then by name.
 */
export function groupComputers(
  keys: VaultDeviceView[],
  harnessesByRuntime: Record<string, RuntimeHarnessSummary> = {},
): ComputerView[] {
  const groups = new Map<string, VaultDeviceView[]>();
  const machineByHost = new Map<string, string>();
  for (const key of keys) {
    const host = shortHostName(key.host);
    if (key.machineId && host) machineByHost.set(host, `machine:${key.machineId}`);
  }
  for (const key of keys) {
    let id = computerKey(key);
    const host = shortHostName(key.host);
    if (!key.machineId && host && machineByHost.has(host)) id = machineByHost.get(host)!;
    groups.set(id, [...(groups.get(id) ?? []), key]);
  }

  const computers: ComputerView[] = [];
  for (const [id, members] of groups) {
    const runtimes = members.filter((key) => key.kind === "runtime");
    const apps = members.filter((key) => key.kind === "device");
    const chosen =
      [...runtimes, ...apps].find((key) => !generatedName(key.name, key)) ?? null;
    const anyHost = members.find((key) => key.host)?.host ?? null;
    const name = chosen?.name.trim() || shortHostName(anyHost) || members[0]!.name || id;
    const describe = members.find((key) => key.os) ?? members[0]!;
    // A removed or rejected worker key takes no work, so it offers nothing.
    const working = runtimes.filter((key) => key.approvalState === "approved" || key.approvalState === "pending");
    const harnesses = [
      ...new Set(working.flatMap((key) => harnessesByRuntime[key.id]?.ready ?? [])),
    ].sort((a, b) => a.localeCompare(b));
    const perRuntime = (pick: (summary: RuntimeHarnessSummary) => Array<{ harnessId: string; name: string }> | undefined) => {
      const out: InstallableHarness[] = [];
      for (const key of working) {
        const summary = harnessesByRuntime[key.id];
        for (const harness of (summary && pick(summary)) ?? []) {
          if (harnesses.includes(harness.name) || out.some((item) => item.harnessId === harness.harnessId)) continue;
          out.push({ ...harness, runtimeId: key.id });
        }
      }
      return out;
    };
    const signIn = perRuntime((summary) => summary.signIn);
    const installable = perRuntime((summary) => summary.installable).filter(
      (harness) => !signIn.some((item) => item.harnessId === harness.harnessId),
    );
    computers.push({
      id,
      name,
      host: anyHost,
      os: describe.os,
      arch: describe.arch,
      roles: [...(runtimes.length ? (["worker"] as const) : []), ...(apps.length ? (["app"] as const) : [])],
      online: members.some((key) => key.online),
      lastSeen: latest(members.map((key) => key.lastSeen)),
      approvalState: summaryState(members),
      harnesses,
      installable,
      signIn,
      unavailable: platformLimits(describe.os),
      keys: members,
    });
  }
  return computers.sort(
    (a, b) =>
      Number(b.roles.includes("worker")) - Number(a.roles.includes("worker")) ||
      a.name.localeCompare(b.name),
  );
}
