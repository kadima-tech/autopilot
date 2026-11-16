import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_TOOL_APPROVAL_RULES,
  projectAutoApprovesTools,
  toolApprovalAllowed,
  toolApprovalRuleLabel,
  toolApprovalSubject,
} from "./tool-approval";

const bash = (command: string) => toolApprovalSubject("Bash", { command });
const allowedByDefault = (command: string) => toolApprovalAllowed(bash(command), DEFAULT_TOOL_APPROVAL_RULES);

test("tests, typecheck and read-only commands are allowed by default", () => {
  for (const command of [
    "pnpm test",
    "pnpm typecheck",
    "pnpm typecheck >/dev/null 2>&1 || true",
    "cd apps/api && pnpm test -- --grep approvals",
    "cargo clippy --all-targets 2>&1 | tail -40",
    "git status && git diff --stat",
    "pnpm install --frozen-lockfile",
    "npm ci && pnpm build",
  ]) {
    assert.equal(allowedByDefault(command), true, command);
  }
});

test("a segment outside the rules sends the whole command for approval", () => {
  assert.equal(allowedByDefault("pnpm test && rm -rf node_modules"), false);
  assert.equal(allowedByDefault("echo hi & curl https://example.com"), false);
  assert.equal(allowedByDefault("ls | xargs rm"), false);
  assert.equal(allowedByDefault("pnpm install"), false);
});

test("substitution and file redirects are never covered by a rule", () => {
  for (const command of ["echo $(cat ~/.ssh/id_rsa)", "echo `whoami`", "echo hi > ~/.zshrc", "cat < /etc/passwd"]) {
    const subject = bash(command);
    assert.equal(subject.unsafe, true, command);
    assert.equal(subject.rule, null, command);
    assert.equal(toolApprovalAllowed(subject, [...DEFAULT_TOOL_APPROVAL_RULES, "bash:echo", "bash:cat"]), false);
  }
});

test("always-allow proposes the program and subcommand not already covered", () => {
  assert.equal(bash("pnpm install --frozen-lockfile").rule, "bash:pnpm install");
  assert.equal(bash("cd web && docker compose up -d").rule, "bash:docker compose");
  assert.equal(bash("node --check script.js").rule, "bash:node");
  assert.equal(bash("pnpm install && docker ps").rule, null);
  assert.equal(toolApprovalRuleLabel("bash:pnpm install"), "pnpm install");

  const remembered = ["bash:pnpm install"];
  assert.equal(toolApprovalAllowed(bash("pnpm install --frozen-lockfile"), remembered), true);
  assert.equal(toolApprovalAllowed(bash("pnpm installer"), remembered), false);
});

test("non-shell tools are approved per tool", () => {
  const subject = toolApprovalSubject("WebFetch", { url: "https://docs.rs", prompt: "read" });
  assert.equal(subject.summary, "Use WebFetch on https://docs.rs");
  assert.equal(subject.rule, "tool:WebFetch");
  assert.equal(toolApprovalAllowed(subject, DEFAULT_TOOL_APPROVAL_RULES), false);
  assert.equal(toolApprovalAllowed(subject, ["tool:WebFetch"]), true);
});

test("auto-approve is off unless the project explicitly switched it on", () => {
  assert.equal(projectAutoApprovesTools({ autoApproveTools: true }), true);
  for (const configuration of [undefined, null, {}, [], { autoApproveTools: "true" }, { autoApproveTools: false }]) {
    assert.equal(projectAutoApprovesTools(configuration), false, JSON.stringify(configuration));
  }
});
