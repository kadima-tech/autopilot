import assert from "node:assert/strict";
import test from "node:test";
import { groupComputers, machineIdFromRaw, osLabel, platformLimits, shortHostName } from "./computers";
import type { VaultDeviceView } from "./vault-settings";

function key(overrides: Partial<VaultDeviceView>): VaultDeviceView {
  return {
    kind: "runtime",
    id: "rt_x",
    name: "x",
    host: null,
    os: "darwin",
    arch: "arm64",
    machineId: null,
    publicKey: null,
    fingerprint: null,
    approvalState: "approved",
    approvedBy: null,
    approvedAt: null,
    removedAt: null,
    online: false,
    lastSeen: null,
    createdAt: "2026-11-15T00:00:00.000Z",
    wrapped: false,
    ...overrides,
  };
}

test("the machine id is a hash of the normalised hardware id, shared with the native app", () => {
  // Same vector as `machine_id_from_raw` in apps/native/shared/src/machine.rs.
  const raw = "6F1C2A5E-0B9D-4C8E-9F3A-2D7E1B4C5A60";
  assert.equal(machineIdFromRaw(raw), "mach_822afc3128d4558f09f2");
  assert.equal(machineIdFromRaw(` ${raw.toLowerCase()}\n`), "mach_822afc3128d4558f09f2");
  assert.equal(machineIdFromRaw("   "), null);
});

test("host names compare without their domain or case", () => {
  assert.equal(shortHostName("Sjaaks-MacBook-Pro-2.home"), "sjaaks-macbook-pro-2");
  assert.equal(shortHostName("sjaaks-macbook-pro-2.local"), "sjaaks-macbook-pro-2");
  assert.equal(shortHostName("localhost"), null);
  assert.equal(shortHostName(null), null);
});

test("the app and the worker on one machine are one computer, named by the person", () => {
  const computers = groupComputers(
    [
      key({ id: "rt_local", name: "runtime-sjaaks-macbook-pro-2.home", host: "sjaaks-macbook-pro-2.home", machineId: "mach_a", online: true, lastSeen: "2026-11-15T10:00:00.000Z" }),
      key({ kind: "device", id: "cdev_1", name: "Sjaak's MacBook Pro", host: "Sjaaks-MacBook-Pro-2.local", machineId: "mach_a", approvalState: "pending", lastSeen: "2026-11-15T11:00:00.000Z" }),
      key({ id: "rt_mac_studio", name: "Mac Studio", host: "macstudistartor.home", machineId: "mach_b", online: true }),
    ],
    {
      rt_local: { ready: ["Codex CLI", "Claude Code"], installable: [] },
      rt_mac_studio: { ready: ["Claude Code"], installable: [{ harnessId: "codex", name: "Codex CLI" }] },
    },
  );
  assert.deepEqual(
    computers.map((computer) => [computer.name, computer.roles, computer.keys.length]),
    [
      ["Mac Studio", ["worker"], 1],
      ["Sjaak's MacBook Pro", ["worker", "app"], 2],
    ],
  );
  const macbook = computers[1]!;
  assert.equal(macbook.id, "machine:mach_a");
  assert.equal(macbook.approvalState, "pending", "a key waiting for approval puts the whole computer in front of the user");
  assert.equal(macbook.online, true);
  assert.equal(macbook.lastSeen, "2026-11-15T11:00:00.000Z");
  assert.deepEqual(macbook.harnesses, ["Claude Code", "Codex CLI"]);
  assert.deepEqual(macbook.installable, []);
  assert.deepEqual(computers[0]!.installable, [{ harnessId: "codex", name: "Codex CLI", runtimeId: "rt_mac_studio" }]);
});

test("a Windows computer names its OS and lists what does not work there, with the reason", () => {
  assert.equal(osLabel("win32"), "Windows");
  assert.equal(osLabel("darwin"), "macOS");
  assert.equal(osLabel("macos"), "macOS", "the native app reports Rust's spelling");
  assert.equal(platformLimits("windows").length, 2);
  assert.equal(osLabel("freebsd"), "freebsd");
  assert.equal(osLabel(""), null);
  const [windows] = groupComputers([key({ id: "rt_pc", name: "Gaming PC", os: "win32", machineId: "mach_w" })]);
  assert.deepEqual(windows!.unavailable.map((limit) => limit.id), ["workspace-encryption", "openshell"]);
  assert.ok(windows!.unavailable.every((limit) => limit.reason.length > 20));
  assert.deepEqual(platformLimits("darwin"), []);
  assert.deepEqual(groupComputers([key({ os: "darwin" })])[0]!.unavailable, []);
});

test("a key from an older client without a machine id joins its machine by host name", () => {
  const computers = groupComputers([
    key({ id: "rt_local", name: "runtime-sjaaks-macbook-pro-2.home", host: "sjaaks-macbook-pro-2.home", machineId: "mach_a" }),
    key({ kind: "device", id: "cdev_1", name: "This device", host: "Sjaaks-MacBook-Pro-2.local" }),
  ]);
  assert.equal(computers.length, 1);
  assert.equal(computers[0]!.id, "machine:mach_a");
  assert.equal(computers[0]!.name, "sjaaks-macbook-pro-2", "generated names fall back to the host");
});

test("keys with neither machine id nor host stay separate computers", () => {
  const computers = groupComputers([
    key({ kind: "device", id: "cdev_1", name: "This device" }),
    key({ kind: "device", id: "cdev_2", name: "This device" }),
  ]);
  assert.deepEqual(computers.map((computer) => computer.id), ["key:device:cdev_1", "key:device:cdev_2"]);
});

test("a computer whose keys were all removed reads as removed; any approved key reads as approved", () => {
  assert.equal(groupComputers([key({ approvalState: "removed" })])[0]!.approvalState, "removed");
  assert.equal(
    groupComputers([
      key({ id: "a", machineId: "m", approvalState: "removed" }),
      key({ id: "b", kind: "device", machineId: "m", approvalState: "approved" }),
    ])[0]!.approvalState,
    "approved",
  );
});

test("a computer runs as many agents as its setting, its worker or the default says, in that order", async () => {
  const { agentsPerComputer, DEFAULT_AGENTS_PER_COMPUTER, MAX_AGENTS_PER_COMPUTER } = await import("./index");
  assert.equal(agentsPerComputer(null, {}), DEFAULT_AGENTS_PER_COMPUTER);
  assert.equal(agentsPerComputer(null, { maxConcurrent: 2 }), 2);
  assert.equal(agentsPerComputer(null, {}, "6"), 6, "the deployment's default applies when the worker asks for nothing");
  assert.equal(agentsPerComputer(null, { maxConcurrent: 2 }, "6"), 2);
  // What is set in the app wins over the worker's own setting.
  assert.equal(agentsPerComputer(12, { maxConcurrent: 2 }, "6"), 12);
  assert.equal(agentsPerComputer(0, { maxConcurrent: 0 }, ""), DEFAULT_AGENTS_PER_COMPUTER);
  assert.equal(agentsPerComputer(10_000, null), MAX_AGENTS_PER_COMPUTER);
});

test("a harness installed but signed in nowhere is offered a sign-in, never listed as ready", () => {
  const [studio] = groupComputers([key({ id: "rt_mac_studio", name: "Mac Studio", machineId: "mach_b", online: true })], {
    rt_mac_studio: {
      ready: ["Claude Code"],
      installable: [{ harnessId: "grok", name: "Grok Build" }],
      signIn: [{ harnessId: "grok", name: "Grok Build" }],
    },
  });
  assert.deepEqual(studio!.harnesses, ["Claude Code"]);
  assert.deepEqual(studio!.signIn, [{ harnessId: "grok", name: "Grok Build", runtimeId: "rt_mac_studio" }]);
  assert.deepEqual(studio!.installable, [], "an installed harness is not offered an install");
});
