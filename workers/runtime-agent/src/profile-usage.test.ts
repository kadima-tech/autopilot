import assert from "node:assert/strict";
import test from "node:test";
import { createVaultKey, encryptHarnessCredential, type HarnessCredentialProbe, type HarnessUsage } from "@autopilot/contracts";
import { setWorkerHarnessModules } from "./harness-modules";
import type { UsageCredential, WorkerHarnessModule } from "./harness-modules/types";
import { emptyUsage } from "./harness-modules/usage-kit";
import {
  brokerTokenRequester,
  forgetProfileUsage,
  noUsageSource,
  profileUsageSignature,
  readProfileUsage,
  type BrokerTokenAnswer,
} from "./profile-usage";
import { parseClaudeRateLimitHeaders, probeClaudeCredentialUsage } from "../../../plugins/harness-claude/module";
import { probeCodexCredentialUsage } from "../../../plugins/harness-codex/module";
import { dshModule } from "../../../plugins/harness-dsh/module";

function okUsage(plan: string): HarnessUsage {
  return { ...emptyUsage(""), status: "ok", plan, detail: null, fetchedAt: new Date().toISOString() };
}

/** A harness whose usage hook records what it was given instead of calling a provider. */
function fakeHarness(id: string, seen: UsageCredential[]): WorkerHarnessModule {
  return {
    id,
    adapter: async () => ({ status: "completed" }) as never,
    credentialUsage: async (credential) => {
      seen.push(credential);
      return okUsage(`${credential.kind} plan`);
    },
  };
}

async function probe(vaultKey: string, profileId: string, harnessId: string, value: string): Promise<HarnessCredentialProbe> {
  return {
    profileId,
    harnessId,
    kind: "claude_code_oauth_token",
    envVar: "CLAUDE_CODE_OAUTH_TOKEN",
    ciphertext: await encryptHarnessCredential(vaultKey, value),
  };
}

const noBroker = async (): Promise<BrokerTokenAnswer> => ({ ok: false, error: "unused" });

test("a vault account's allowance is read with its decrypted credential", async () => {
  const seen: UsageCredential[] = [];
  setWorkerHarnessModules([fakeHarness("fake-vault", seen)]);
  const vaultKey = await createVaultKey();

  const reports = await readProfileUsage({
    vaultKey,
    credentials: [await probe(vaultKey, "prof_vault", "fake-vault", "sk-ant-oat01-secret")],
    brokerProfiles: [],
    brokerToken: noBroker,
  });

  assert.deepEqual(reports.map((report) => [report.profileId, report.usage.status, report.usage.plan]), [
    ["prof_vault", "ok", "claude_code_oauth_token plan"],
  ]);
  assert.deepEqual(seen, [{ kind: "claude_code_oauth_token", value: "sk-ant-oat01-secret", accountId: null, plan: null }]);
  // The report never carries the credential.
  assert.doesNotMatch(JSON.stringify(reports), /secret/);
});

test("a broker account's allowance is read with a token the control plane minted", async () => {
  const seen: UsageCredential[] = [];
  setWorkerHarnessModules([fakeHarness("fake-broker", seen)]);
  const asked: string[] = [];

  const reports = await readProfileUsage({
    vaultKey: null,
    credentials: [],
    brokerProfiles: [{ profileId: "prof_broker", harnessId: "fake-broker" }],
    brokerToken: async (profileId) => {
      asked.push(profileId);
      return { ok: true, accessToken: "access-token", accountId: "acct_1", plan: "pro" };
    },
  });

  assert.deepEqual(asked, ["prof_broker"]);
  assert.deepEqual(seen, [{ kind: "broker", value: "access-token", accountId: "acct_1", plan: "pro" }]);
  assert.equal(reports[0]?.usage.plan, "broker plan");
});

test("a refused broker token is an error, and a harness without a usage hook asks for no token", async () => {
  setWorkerHarnessModules([fakeHarness("fake-refused", []), { id: "fake-silent", adapter: async () => ({}) as never }]);
  const asked: string[] = [];
  const reports = await readProfileUsage({
    vaultKey: null,
    credentials: [],
    brokerProfiles: [
      { profileId: "prof_refused", harnessId: "fake-refused" },
      { profileId: "prof_silent", harnessId: "fake-silent" },
    ],
    brokerToken: async (profileId) => {
      asked.push(profileId);
      return { ok: false, error: "Sign in again to reconnect this account." };
    },
  });

  assert.deepEqual(asked, ["prof_refused"]);
  assert.equal(reports[0]?.usage.status, "error");
  assert.match(reports[0]?.usage.detail ?? "", /reconnect/);
  assert.equal(reports[1]?.usage.status, "unavailable");
  assert.match(reports[1]?.usage.detail ?? "", /No usage source/);
});

test("a cached reading is reused until the account's credential changes", async () => {
  const seen: UsageCredential[] = [];
  setWorkerHarnessModules([fakeHarness("fake-cache", seen)]);
  const sources = {
    vaultKey: null,
    credentials: [],
    brokerProfiles: [{ profileId: "prof_cache", harnessId: "fake-cache" }],
    brokerToken: async (): Promise<BrokerTokenAnswer> => ({ ok: true, accessToken: "t", accountId: null, plan: null }),
  };
  const first = await readProfileUsage(sources);
  await readProfileUsage(sources);
  assert.equal(seen.length, 1);
  assert.equal(profileUsageSignature(first), profileUsageSignature(await readProfileUsage(sources)));

  forgetProfileUsage(["prof_cache"]);
  await readProfileUsage(sources);
  assert.equal(seen.length, 2);
});

test("a credits key with no balance source says it is billed as credits", () => {
  const usage = noUsageSource("opencode_api_key");
  assert.equal(usage.status, "unavailable");
  assert.match(usage.detail ?? "", /API credits/);
  assert.match(noUsageSource("broker").detail ?? "", /No usage source/);
});

test("broker token requests are answered by their result, and fail when the socket is down", async () => {
  const sent: Array<Record<string, unknown>> = [];
  const tokens = brokerTokenRequester((message) => {
    sent.push(message);
    return true;
  });
  const pending = tokens.request("prof_1");
  assert.equal(sent[0]?.type, "broker.token");
  assert.equal(sent[0]?.profileId, "prof_1");
  tokens.answer({ type: "broker.token.result", requestId: sent[0]?.requestId, ok: true, accessToken: "t", accountId: "a", planType: "plus" });
  assert.deepEqual(await pending, { ok: true, accessToken: "t", accountId: "a", plan: "plus" });

  const refused = tokens.request("prof_2");
  tokens.answer({ type: "broker.token.result", requestId: sent[1]?.requestId, ok: false, error: "Revoked." });
  assert.deepEqual(await refused, { ok: false, error: "Revoked." });

  const offline = brokerTokenRequester(() => false);
  const answer = await offline.request("prof_3");
  assert.equal(answer.ok, false);
});

test("Claude's plan windows are read from the unified rate-limit headers", () => {
  const usage = parseClaudeRateLimitHeaders(
    new Headers({
      "anthropic-ratelimit-unified-5h-utilization": "0.425",
      "anthropic-ratelimit-unified-5h-reset": "1767243600",
      "anthropic-ratelimit-unified-7d-utilization": "0.1",
    }),
  );
  assert.equal(usage?.status, "ok");
  assert.equal(usage?.allowance, "windowed");
  assert.deepEqual(
    usage?.windows.map((window) => [window.key, window.usedPercent, window.windowSeconds, window.resetsAt]),
    [
      ["five_hour", 42.5, 18000, "2026-01-01T05:00:00.000Z"],
      ["seven_day", 10, 604800, null],
    ],
  );
  assert.equal(parseClaudeRateLimitHeaders(new Headers()), null);
});

test("each harness reads only the credential kinds it knows", async () => {
  assert.equal(await probeClaudeCredentialUsage({ kind: "broker", value: "t", accountId: null, plan: null }), null);
  const apiKey = await probeCodexCredentialUsage({ kind: "openai_api_key", value: "sk-x", accountId: null, plan: null });
  assert.equal(apiKey?.plan, "OpenAI API");
  assert.equal(await probeCodexCredentialUsage({ kind: "claude_code_oauth_token", value: "t", accountId: null, plan: null }), null);
  assert.equal(await dshModule.credentialUsage?.({ kind: "opencode_api_key", value: "k", accountId: null, plan: null }), null);
});
