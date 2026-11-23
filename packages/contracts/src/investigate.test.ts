import assert from "node:assert/strict";
import { test } from "node:test";
import {
  checkInvestigation,
  investigationHookDecision,
  investigationRuleLine,
  projectInvestigationMode,
  redactSecrets,
  type InvestigationCheckInput,
} from "./investigate";

const target = { scope: ["~/Library/Logs/MyApp"], cwd: "~/Library/Logs/MyApp" };
const run = (subject: string, more: Partial<InvestigationCheckInput> = {}) =>
  checkInvestigation({ op: "run", subject, rules: [], mode: "ask", ...target, ...more });

test("reading the approved app's logs never asks", () => {
  assert.equal(checkInvestigation({ op: "read", subject: "app.log", rules: [], mode: "ask", ...target }).decision, "allow");
  assert.equal(run("tail -n 200 ~/Library/Logs/MyApp/app.log").decision, "allow");
});

test("an uncovered command asks, and its don't-ask-again rule then covers it", () => {
  const first = run("appctl restart --soft");
  assert.equal(first.decision, "ask");
  assert.equal(first.prefix, "Run(appctl restart:*)");
  assert.equal(run("appctl restart", { rules: [{ behavior: "allow", pattern: first.prefix! }] }).decision, "allow");
  assert.equal(run("appctl restartall", { rules: [{ behavior: "allow", pattern: first.prefix! }] }).decision, "ask");
});

test("deny beats a broader allow, and ask beats allow", () => {
  const rules = [
    { behavior: "allow" as const, pattern: "Run(appctl clear-*)" },
    { behavior: "deny" as const, pattern: "Run(appctl clear-data)" },
  ];
  assert.equal(run("appctl clear-data", { rules }).decision, "deny");
  assert.equal(run("appctl clear-cache", { rules }).decision, "allow");
  assert.equal(
    run("npm run test:e2e", { rules: [{ behavior: "allow", pattern: "Run(npm run:*)" }, { behavior: "ask", pattern: "Run(npm run test:*)" }] }).decision,
    "ask",
  );
});

test("a compound command is checked part by part", () => {
  const check = run("appctl status && appctl restart", { rules: [{ behavior: "allow", pattern: "Run(appctl status)" }] });
  assert.equal(check.decision, "ask");
  assert.deepEqual(check.parts.map((part) => part.decision), ["allow", "ask"]);
  assert.equal(check.prefix, "Run(appctl restart:*)");
  assert.equal(run("git status; rm -rf ~", { rules: [{ behavior: "allow", pattern: "Run(git status)" }] }).decision, "ask");
});

test("modes: ask by default, bypass never overrides deny", () => {
  assert.equal(projectInvestigationMode({}), "ask");
  assert.equal(projectInvestigationMode({ investigateMode: "bypass" }), "bypass");
  assert.equal(projectInvestigationMode({ investigateMode: "everything" }), "ask");
  assert.equal(run("cat /etc/hosts").decision, "ask");
  assert.equal(run("cat /etc/hosts", { mode: "acceptReads" }).decision, "allow");
  assert.equal(run("appctl clear-data", { mode: "bypass", rules: [{ behavior: "deny", pattern: "Run(appctl clear-data)" }] }).decision, "deny");
});

test("a hook allows, asks or denies like a PreToolUse hook", () => {
  assert.equal(investigationHookDecision(0), "allow");
  assert.equal(investigationHookDecision(2), "deny");
  assert.equal(investigationHookDecision(1), "ask");
  assert.equal(run("ls", { hook: "deny" }).decision, "deny");
});

test("output is redacted", () => {
  assert.equal(redactSecrets("retry account=x token=abcdef123456"), "retry account=x token=[redacted]");
  assert.equal(redactSecrets("value hunter2-long", ["hunter2-long"]), "value [redacted]");
});

test("a rule names its level and reach", () => {
  assert.equal(investigationRuleLine({ level: "user", runtimeId: "rt_1" }), "User rule · This computer");
  assert.equal(investigationRuleLine({ level: "project", runtimeId: null }), "Project rule · All my computers in this project");
});
