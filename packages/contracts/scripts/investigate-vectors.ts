/*
 * Investigation vectors: inputs with the TypeScript answers, so
 * `crates/contracts` is held to the same permission decisions, redaction,
 * paths and labels (`src/investigate.ts`).
 */

import {
  capInvestigationOutput,
  checkInvestigation,
  investigationRuleLabel,
  normalizeInvestigationPath,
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
  const caps = [{ text: "abcdefghij", limit: 4, expected: capInvestigationOutput("abcdefghij", 4) }];
  return `${JSON.stringify({ checks, redactions, paths, labels, caps }, null, 2)}\n`;
}
