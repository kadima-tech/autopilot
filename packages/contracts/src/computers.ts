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

import type { ClientDeviceApprovalState,VaultDeviceView } from "./vault-settings";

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
