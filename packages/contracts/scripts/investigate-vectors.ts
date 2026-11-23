/*
 * Investigation vectors: inputs with the TypeScript answers, so
 * `crates/contracts` is held to the same permission decisions, redaction,
 * paths and labels (`src/investigate.ts`).
 */

import {
  capInvestigationOutput,
  checkInvestigation,
  investigationLogins,
  investigationRuleLabel,
  liveCommandEffect,
  normalizeInvestigationPath,
  sqlIsRead,
  redactSecrets,
  type InvestigationCheckInput,
} from "../src/investigate";

export function renderInvestigateVectors(): string {
  const target = { scope: ["~/Library/Logs/MyApp", "~/Library/Application Support/MyApp"], cwd: "~/Library/Logs/MyApp" };
  const c = (name: string, input: Partial<InvestigationCheckInput> & { subject: string }): { name: string; input: InvestigationCheckInput } => ({
    name,
    input: { op: "run", rules: [], mode: "ask", scope: target.scope, cwd: target.cwd, hook: null, ...input },
  });
  const cases = [
    c("a read inside the target never asks", { op: "read", subject: "~/Library/Logs/MyApp/app.log" }),
    c("a relative read resolves in the target", { op: "read", subject: "app.log" }),
    c("a read outside the target asks and offers its folder", { op: "read", subject: "/etc/hosts" }),
    c("accept reads lets a read outside pass", { op: "read", subject: "/etc/hosts", mode: "acceptReads" }),
    c("a deny Read rule blocks a read inside", { op: "read", subject: "~/Library/Application Support/MyApp/secrets.json", rules: [{ behavior: "deny", pattern: "Read(~/Library/Application Support/MyApp/secrets.*)" }] }),
    c("a URL asks and offers its domain", { op: "read", subject: "http://localhost:3000/health" }),
    c("a Fetch rule allows a URL", { op: "read", subject: "http://localhost:3000/health", rules: [{ behavior: "allow", pattern: "Fetch(domain:localhost)" }] }),
    c("tail of a log in the target runs", { subject: "tail -n 20 app.log" }),
    c("a read-only system command runs", { subject: "ps aux | grep MyApp" }),
    c("an uncovered command asks with its prefix", { subject: "appctl restart --soft" }),
    c("a and b with only a allowed asks for b", { subject: "tail -n 20 app.log && appctl restart" }),
    c("an allow rule with a prefix covers the command", { subject: "appctl restart --soft", rules: [{ behavior: "allow", pattern: "Run(appctl restart:*)" }] }),
    c("a deny rule beats a broader allow", { subject: "appctl clear-data", rules: [{ behavior: "allow", pattern: "Run(appctl clear-*)" }, { behavior: "deny", pattern: "Run(appctl clear-data)" }] }),
    c("an ask rule beats an allow and offers no prefix", { subject: "npm run test:e2e", rules: [{ behavior: "allow", pattern: "Run(npm run:*)" }, { behavior: "ask", pattern: "Run(npm run test:*)" }] }),
    c("an allowed prefix cannot hide a second command", { subject: "git status; rm -rf ~/x", rules: [{ behavior: "allow", pattern: "Run(git status)" }] }),
    c("two unknown programs ask without a prefix", { subject: "make debug && ./run.sh" }),
    c("a file redirect asks", { subject: "cat app.log > /tmp/copy.log" }),
    c("bypass allows what no rule denies", { subject: "appctl restart", mode: "bypass" }),
    c("bypass still honours deny", { subject: "appctl clear-data", mode: "bypass", rules: [{ behavior: "deny", pattern: "Run(appctl clear-data)" }] }),
    c("a hook can allow", { subject: "appctl restart", hook: "allow" }),
    c("a hook can deny a read-only command", { subject: "ls", hook: "deny" }),
    c("a hook allow does not beat a deny rule", { subject: "appctl clear-data", hook: "allow", rules: [{ behavior: "deny", pattern: "Run(appctl clear-data)" }] }),
    c("cat outside the target asks in ask mode", { subject: "cat /etc/passwd" }),
    c("a dot-dot escape is outside the target", { subject: "cat ../../../../etc/passwd" }),
    c("a bare Run rule allows every command", { subject: "appctl restart", rules: [{ behavior: "allow", pattern: "Run" }] }),
    c("no target means file reads ask", { subject: "cat app.log", scope: [], cwd: null }),
    c("a count or a flag's value is not a file", { subject: "tail -n 2 app.log", scope: ["~/Library/Logs/MyApp/app.log"] }),
    c("grep's pattern is not a file", { subject: "grep -m 5 -A 2 error app.log" }),
    c("grep outside the target asks for its file only", { subject: "grep error /var/log/system.log" }),
    c("jq's filter is not a file", { subject: "jq .version ~/Library/Logs/MyApp/state.json" }),
    c("a read-only query through a grant runs", { subject: `psql "$DATABASE_URL" -c "select id from runs limit 5"`, liveSystem: true, scope: [], cwd: null }),
    c("a write through a grant asks even in bypass", { subject: `psql "$DATABASE_URL" -c "delete from runs"`, liveSystem: true, mode: "bypass", rules: [{ behavior: "allow", pattern: "Run" }] }),
    c("an unknown program against a live system is a write", { subject: "prisma migrate deploy", liveSystem: true, hook: "allow" }),
    c("a built-in read-only command on a live system stays local", { subject: "ls", liveSystem: true }),
    c("a GET through a grant reads", { subject: "curl -sS https://api.example.com/v1/jobs", liveSystem: true }),
    c("a POST through a grant writes", { subject: "curl -sS -X POST https://api.example.com/v1/jobs", liveSystem: true }),
    c("a URL read of a live system reads", { op: "read", subject: "https://api.example.com/health", liveSystem: true }),
    c("a substitution against a live system is a write", { subject: `psql -c "$(cat q.sql)"`, liveSystem: true }),
    c("a deny rule still beats a live write", { subject: `psql -c "drop table runs"`, liveSystem: true, rules: [{ behavior: "deny", pattern: "Run(psql:*)" }] }),
    c("a login read on an app target runs", { subject: "gcloud logging read 'severity>=ERROR' --limit 50" }),
    c("a login write on an app target asks even when allowed", { subject: "gcloud run jobs execute migrate", rules: [{ behavior: "allow", pattern: "Run(gcloud:*)" }] }),
    c("gh api with a field writes", { subject: "gh api -f title=x repos/o/r/issues" }),
  ];
  const checks = cases.map(({ name, input }) => ({ name, input, expected: checkInvestigation(input) }));
  const redactions = [
    "token=abcd1234efgh",
    "Authorization: Bearer abc.def.ghijklmnop",
    "key ghp_0123456789abcdefghijABCDEFGHIJ end",
    "aws AKIAABCDEFGHIJKLMNOP",
    "OPENAI sk-proj-abcdefghijklmnopqrstuvwxyz",
    "retry account=sjaak@example.com password: hunter22",
    "the vault value s3cr3t-value appears",
    "nothing secret here, just 12 lines",
  ].map((text) => ({ text, known: ["s3cr3t-value"], expected: redactSecrets(text, ["s3cr3t-value"]) }));
  const paths = [["app.log", "~/Library/Logs/MyApp"], ["../x", "/a/b"], ["/a/./b/../c/", null], ["~/../..", null]].map(([path, cwd]) => ({ path, cwd, expected: normalizeInvestigationPath(path!, cwd) }));
  const labels = ["Run(appctl restart:*)", "Run(git status)", "Read(~/Library/Logs/**)", "Run", "Fetch(domain:localhost)"].map((pattern) => ({ pattern, expected: investigationRuleLabel(pattern) }));
  const live = [
    ["psql", "-c", "select 1"],
    ["psql", "--command=SHOW search_path"],
    ["psql", "-c", "select 1", "-c", "update t set a = 1"],
    ["psql", "-f", "x.sql"],
    ["mysql", "-e", "select * from t"],
    ["/usr/local/bin/psql", "-c", "\\d runs"],
    ["curl", "-I", "https://x"],
    ["curl", "-XDELETE", "https://x"],
    ["curl", "--json", "{}", "https://x"],
    ["wget", "-qO-", "https://x"],
    ["wget", "--post-data=a", "https://x"],
    ["bq", "query", "SELECT 1"],
    ["bq", "query", "--destination_table", "d.t", "SELECT 1"],
    ["bq", "rm", "d.t"],
    ["gh", "pr", "list"],
    ["gh", "pr", "merge", "1"],
    ["gh", "api", "--method", "GET", "x"],
    ["aws", "ec2", "describe-instances"],
    ["aws", "s3api", "put-object"],
    ["kubectl", "rollout", "status", "deploy/x"],
    ["kubectl", "logs", "pod"],
    ["az", "account", "show"],
    ["firebase", "frobnicate"],
    ["pg_restore", "x"],
    ["ls", "-la"],
  ].map((words) => ({ words, expected: liveCommandEffect(words) }));
  const sql = [
    "select 1",
    "SELECT 'drop' -- delete\n",
    "select 1; select 2",
    "with a as (select 1) select * from a",
    "explain select 1",
    "explain analyze select 1",
    "select * from t for update",
    "select setval('s', 1)",
    "insert into t values (1)",
    "/* x */ select 1",
    "/* unterminated select 1",
    'select "update" from t',
    "\\dt",
    "\\copy t to x",
    "",
  ].map((text) => ({ text, expected: sqlIsRead(text) }));
  const logins = ["gcloud config list && bq ls", "psql -c 'select 1' | grep x; aws s3 ls", "ls -la", "/opt/bin/kubectl get ns"].map((command) => ({ command, expected: investigationLogins(command) }));
  const caps = [{ text: "abcdefghij", limit: 4, expected: capInvestigationOutput("abcdefghij", 4) }];
  return `${JSON.stringify({ checks, redactions, paths, labels, caps, live, sql, logins }, null, 2)}\n`;
}
