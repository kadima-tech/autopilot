import assert from "node:assert/strict";
import { test } from "node:test";
import {
  checkInvestigation,
  investigationHookDecision,
  investigationLogins,
  investigationRuleLine,
  liveCommandEffect,
  projectInvestigationMode,
  sqlIsRead,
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

/* Live systems */

const live = (subject: string, more: Partial<InvestigationCheckInput> = {}) =>
  checkInvestigation({ op: "run", subject, rules: [], mode: "ask", scope: [], cwd: null, liveSystem: true, ...more });

test("a read-only query through a grant runs without asking", () => {
  for (const command of [
    `psql "$DATABASE_URL" -c "select id, status from runs order by created_at desc limit 5"`,
    `psql "$DATABASE_URL" -c '\\dt+'`,
    `mysql -e "SHOW TABLES"`,
    `curl -sS -H "Authorization: Bearer $AUTOPILOT_ACCESS_CREDENTIAL" https://api.example.com/v1/jobs`,
    `pg_dump --schema-only "$DATABASE_URL"`,
  ]) {
    const check = live(command);
    assert.equal(check.decision, "allow", command);
    assert.equal(check.write, false, command);
  }
  assert.equal(checkInvestigation({ op: "read", subject: "https://api.example.com/health", rules: [], mode: "ask", scope: [], liveSystem: true }).decision, "allow");
});

test("a write through a grant always asks, whatever the rules, hook or mode", () => {
  const allowAll = [{ behavior: "allow" as const, pattern: "Run" }];
  for (const command of [
    `psql "$DATABASE_URL" -c "update runs set status = 'failed'"`,
    `psql "$DATABASE_URL" -c "select 1; delete from runs"`,
    `psql "$DATABASE_URL" -c "with x as (delete from runs returning id) select * from x"`,
    `psql "$DATABASE_URL" -c "explain analyze select * from runs"`,
    `psql "$DATABASE_URL" -c "select nextval('seq')"`,
    `psql "$DATABASE_URL" -c "select * into backup from runs"`,
    `psql "$DATABASE_URL" -f migrate.sql`,
    `psql "$DATABASE_URL"`,
    `curl -X POST https://api.example.com/v1/jobs`,
    `curl -d '{"a":1}' https://api.example.com/v1/jobs`,
    `prisma migrate deploy`,
    `psql "$DATABASE_URL" -c "$(cat q.sql)"`,
  ]) {
    for (const more of [{}, { rules: allowAll }, { hook: "allow" as const }, { mode: "bypass" as const }]) {
      const check = live(command, more);
      assert.equal(check.decision, "ask", `${command} ${JSON.stringify(more)}`);
      assert.equal(check.write, true, command);
      assert.equal(check.prefix, null, command);
    }
  }
  // A deny rule still wins.
  assert.equal(live(`psql -c "drop table runs"`, { rules: [{ behavior: "deny", pattern: "Run(psql:*)" }] }).decision, "deny");
});

test("a command run under one of the user's logins is a live read or write anywhere", () => {
  const app = (subject: string) => run(subject);
  assert.equal(app("gcloud logging read 'severity>=ERROR' --limit 50").decision, "allow");
  assert.equal(app("kubectl get pods -n prod").decision, "allow");
  assert.equal(app("aws sts get-caller-identity").decision, "allow");
  assert.equal(app("bq query --use_legacy_sql=false 'SELECT count(*) FROM ds.t'").decision, "allow");
  assert.equal(app("gh api repos/o/r/actions/runs").decision, "allow");
  for (const command of ["gcloud run jobs execute migrate", "kubectl delete pod x", "aws s3 rm s3://b/k", "gh api -X POST repos/o/r/issues", "gcloud sql instances patch db --tier x"]) {
    const check = run(command, { mode: "bypass", rules: [{ behavior: "allow", pattern: "Run" }] });
    assert.equal(check.decision, "ask", command);
    assert.equal(check.write, true, command);
  }
  assert.deepEqual(investigationLogins("gcloud config list && bq ls | grep x; kubectl get ns; gsutil ls"), ["gcloud", "kubectl"]);
});

test("SQL only reads when every statement does", () => {
  assert.equal(sqlIsRead("SELECT 'delete' AS word -- drop table\n"), true);
  assert.equal(sqlIsRead("select 1; select 2;"), true);
  assert.equal(sqlIsRead("select * from t for update"), false);
  assert.equal(sqlIsRead("set role admin"), false);
  assert.equal(sqlIsRead("do $$ begin delete from t; end $$"), false);
  assert.equal(sqlIsRead("select 'unterminated"), false);
  assert.equal(sqlIsRead(""), false);
  assert.equal(liveCommandEffect(["ls"]), null);
});
