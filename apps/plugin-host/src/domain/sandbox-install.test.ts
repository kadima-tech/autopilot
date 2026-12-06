import assert from "node:assert/strict";
import test from "node:test";
import { parseCommand } from "@autopilot/contracts";
import { CommandService } from "./commands";

function service(hub: {
  cancelRun(runId: string): void;
  installSandbox(runtimeId?: string): Promise<{ ok: boolean; detail: string }>;
  refreshModels(harnessId?: string, runtimeId?: string): Promise<{ ok: boolean; detail: string }>;
  installHarness?(runtimeId: string, harnessId: string): Promise<{ ok: boolean; detail: string }>;
  pushVault(): Promise<void>;
}) {
  const commands = new CommandService({} as any, {} as any, {} as any, {} as any);
  commands.attachHub({
    installHarness: async () => ({ ok: false, detail: "not used here" }),
    releaseWorkspaces: () => undefined,
    wake: () => undefined,
    ...hub,
  });
  return commands;
}

test("sandbox.install is a command with an optional runtime", () => {
  const parsed = parseCommand({ type: "sandbox.install", payload: { runtimeId: "rt_remote" } });
  assert.equal(parsed.type, "sandbox.install");
  if (parsed.type === "sandbox.install") assert.equal(parsed.payload.runtimeId, "rt_remote");

  const local = parseCommand({ type: "sandbox.install", payload: {} });
  if (local.type === "sandbox.install") assert.equal(local.payload.runtimeId, undefined);

  assert.throws(() => parseCommand({ type: "sandbox.install", payload: { runtimeId: 7 } }));
});

test("the command asks the requested runtime and reports its outcome", async () => {
  let asked: string | undefined;
  const commands = service({
    cancelRun() {},
    installSandbox: async (runtimeId) => {
      asked = runtimeId;
      return { ok: true, detail: "OpenShell v0.1.7 is installed and its gateway is reachable." };
    },
    refreshModels: async () => ({ ok: true, detail: "refreshed" }),
    pushVault: async () => {},
  });

  const result = await commands.execute({ type: "sandbox.install", payload: { runtimeId: "rt_remote" } }, "test");

  assert.equal(asked, "rt_remote");
  assert.deepEqual(result, {
    ok: true,
    result: { message: "OpenShell v0.1.7 is installed and its gateway is reachable." },
  });
});

test("a failed install surfaces the runtime's explanation", async () => {
  const commands = service({
    cancelRun() {},
    installSandbox: async () => ({ ok: false, detail: "The runtime disconnected while installing OpenShell." }),
    refreshModels: async () => ({ ok: false, detail: "no runtime" }),
    pushVault: async () => {},
  });

  const result = await commands.execute({ type: "sandbox.install", payload: {} }, "test");

  assert.equal(result.ok, false);
  assert.equal(result.error, "The runtime disconnected while installing OpenShell.");
});

test("harness.install asks that computer's runtime for that harness and reports the outcome", async () => {
  let asked: [string, string] | null = null;
  const commands = service({
    cancelRun() {},
    installSandbox: async () => ({ ok: false, detail: "not used" }),
    refreshModels: async () => ({ ok: false, detail: "not used" }),
    installHarness: async (runtimeId, harnessId) => {
      asked = [runtimeId, harnessId];
      return harnessId === "codex"
        ? { ok: true, detail: "Codex CLI 0.167.0 is installed on Mac Studio." }
        : { ok: false, detail: "Grok Build has no npm package; install it from https://x.ai." };
    },
    pushVault: async () => {},
  });

  const ok = await commands.execute({ type: "harness.install", payload: { runtimeId: "rt_mac_studio", harnessId: "codex" } }, "test");
  assert.deepEqual(asked, ["rt_mac_studio", "codex"]);
  assert.deepEqual(ok, { ok: true, result: { message: "Codex CLI 0.167.0 is installed on Mac Studio." } });

  const refused = await commands.execute({ type: "harness.install", payload: { runtimeId: "rt_mac_studio", harnessId: "grok" } }, "test");
  assert.equal(refused.ok, false);
  assert.match(String(refused.error), /no npm package/);
  assert.throws(() => parseCommand({ type: "harness.install", payload: { harnessId: "codex" } }), "a runtime is required");
});
