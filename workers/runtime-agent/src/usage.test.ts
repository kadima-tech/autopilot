import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import type { HarnessInstance } from "@autopilot/contracts";
import { attachUsage, emptyUsage } from "./usage";
import { parseClaudeUsage } from "../../../plugins/harness-claude/module";
import { parseCodexUsage } from "../../../plugins/harness-codex/module";
import { parseDeepSeekBalance } from "../../../plugins/harness-dsh/module";

test("Claude usage maps the known windows, extra usage and the plan", () => {
  const usage = parseClaudeUsage(
    {
      five_hour: { utilization: 42.345, resets_at: "2026-01-01T05:00:00Z" },
      seven_day: { utilization: 130 },
      seven_day_opus: null,
      extra_usage: { is_enabled: true, monthly_limit: 50, used_credits: 12.5, utilization: 25, currency: "EUR" },
    },
    "max",
    "default_claude_max_20x",
  );

  assert.equal(usage.status, "ok");
  assert.equal(usage.plan, "Claude Max");
  assert.equal(usage.subscription, "max");
  assert.equal(usage.allowance, "windowed");
  assert.deepEqual(
    usage.windows.map((window) => [window.key, window.usedPercent, window.windowSeconds]),
    [
      ["five_hour", 42.3, 18000],
      ["seven_day", 100, 604800],
      ["extra_usage", 25, null],
    ],
  );
  assert.equal(usage.windows[0]?.resetsAt, "2026-01-01T05:00:00.000Z");
  const extra = usage.windows[2];
  assert.equal(extra?.remaining, 37.5);
  assert.equal(extra?.limit, 50);
  assert.equal(extra?.unit, "EUR");
  assert.equal(usage.detail, null);
});

test("Claude usage without windows says so, and an empty response is an error", () => {
  const quiet = parseClaudeUsage({ extra_usage: { is_enabled: false, monthly_limit: 10 } }, null, "tier_4");
  assert.equal(quiet.status, "ok");
  assert.equal(quiet.allowance, "unknown");
  assert.equal(quiet.plan, "Claude tier_4");
  assert.match(quiet.detail ?? "", /no active usage windows/);

  const broken = parseClaudeUsage(null, "pro", null);
  assert.equal(broken.status, "error");
  assert.equal(broken.plan, null);
});

test("Codex usage reads rate-limit windows, additional limits and credits", () => {
  const usage = parseCodexUsage({
    plan_type: "plus",
    rate_limit: {
      primary_window: { used_percent: 10, limit_window_seconds: 18000, reset_at: 1767243600 },
      secondary_window: { used_percent: 55.55, limit_window_seconds: 604800 },
    },
    additional_rate_limits: [
      { limit_name: "Codex review", rate_limit: { primary_window: { used_percent: 5, limit_window_seconds: 604800 } } },
      { limit_name: "ignored without a window" },
    ],
    credits: { has_credits: true, balance: "12.5" },
  });

  assert.equal(usage.status, "ok");
  assert.equal(usage.plan, "ChatGPT Plus");
  assert.equal(usage.subscription, "plus");
  assert.equal(usage.allowance, "windowed");
  assert.deepEqual(
    usage.windows.map((window) => [window.key, window.label, window.usedPercent]),
    [
      ["primary", "5-hour window", 10],
      ["secondary", "Weekly", 55.6],
      ["additional-Codex review", "Weekly", 5],
      ["credits", "Credit balance", null],
    ],
  );
  assert.equal(usage.windows[0]?.resetsAt, "2026-01-01T05:00:00.000Z");
  assert.equal(usage.windows[3]?.remaining, 12.5);
});

test("Codex usage reports unlimited and exhausted credits", () => {
  const unlimited = parseCodexUsage({ credits: { unlimited: true } }, "pro");
  assert.equal(unlimited.plan, "ChatGPT Pro");
  assert.equal(unlimited.windows[0]?.unlimited, true);
  assert.equal(unlimited.allowance, "total");

  const exhausted = parseCodexUsage({ plan_type: "team", credits: { has_credits: false } });
  assert.equal(exhausted.plan, "ChatGPT Team");
  assert.deepEqual(exhausted.windows, []);
  assert.equal(exhausted.detail, "No credits remaining.");

  assert.equal(parseCodexUsage("not an object").status, "error");
});

test("DeepSeek balance becomes a total allowance per currency", () => {
  const usage = parseDeepSeekBalance({
    is_available: true,
    balance_infos: [
      { currency: "USD", total_balance: "4.20" },
      { currency: "CNY", total_balance: "not a number" },
    ],
  });
  assert.equal(usage.status, "ok");
  assert.equal(usage.allowance, "total");
  assert.equal(usage.plan, "DeepSeek API");
  assert.deepEqual(
    usage.windows.map((window) => [window.key, window.remaining, window.unit]),
    [["balance-USD", 4.2, "USD"]],
  );
  assert.equal(usage.detail, "Pay-as-you-go balance.");

  const unavailable = parseDeepSeekBalance({ is_available: false, balance_infos: [{ total_balance: 1 }] });
  assert.equal(unavailable.windows[0]?.unit, "CNY");
  assert.equal(unavailable.detail, "This API key is not currently available.");

  const empty = parseDeepSeekBalance({ balance_infos: [] });
  assert.equal(empty.allowance, "unknown");
  assert.match(empty.detail ?? "", /No API balance/);
});

async function claudeInstance(
  t: { after: (fn: () => Promise<void>) => void },
  oauth: Record<string, unknown>,
): Promise<HarnessInstance> {
  const dir = await mkdtemp(path.join(tmpdir(), "autopilot-usage-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await writeFile(path.join(dir, ".credentials.json"), JSON.stringify({ claudeAiOauth: oauth }));
  return {
    id: `rt:claude:${dir}`,
    harnessId: "claude",
    runtimeId: "rt",
    name: "test",
    account: null,
    configPath: dir,
    profileId: null,
    usage: emptyUsage("not refreshed"),
  };
}

test("an expired but refreshable Claude token waits for Claude to renew it", async (t) => {
  const previous = process.env.AUTOPILOT_USAGE_KEYCHAIN;
  process.env.AUTOPILOT_USAGE_KEYCHAIN = "0";
  t.after(() => {
    if (previous === undefined) delete process.env.AUTOPILOT_USAGE_KEYCHAIN;
    else process.env.AUTOPILOT_USAGE_KEYCHAIN = previous;
  });

  const refreshable = await claudeInstance(t, {
    accessToken: "expired-access",
    refreshToken: "refresh",
    expiresAt: Date.now() - 60_000,
    subscriptionType: "pro",
  });
  const lapsed = await claudeInstance(t, {
    accessToken: "expired-access",
    expiresAt: Date.now() - 60_000,
    subscriptionType: "pro",
  });

  const [waiting, expired] = (await attachUsage([refreshable, lapsed])).map((instance) => instance.usage);

  assert.equal(waiting?.status, "unavailable");
  assert.match(waiting?.detail ?? "", /resumes after Claude's next run renews/);
  assert.equal(waiting?.plan, "Claude Pro");
  assert.equal(waiting?.subscription, "pro");

  assert.equal(expired?.status, "error");
  assert.match(expired?.detail ?? "", /sign-in has expired/);
  assert.equal(expired?.plan, "Claude Pro");
});
