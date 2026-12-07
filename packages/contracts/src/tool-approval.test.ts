import assert from "node:assert/strict";
import test from "node:test";
import {
  commandApprovalRules,
  DEFAULT_TOOL_APPROVAL_RULES,
  projectAutoApprovesTools,
  toolApprovalAllowed,
  toolApprovalReach,
  toolApprovalRuleLabel,
  toolApprovalSubject,
  toolDenialMessage,
} from "./tool-approval";

const bash = (command: string) => toolApprovalSubject("Bash", { command });
const allowedByDefault = (command: string) => toolApprovalAllowed(bash(command), DEFAULT_TOOL_APPROVAL_RULES);

test("tests, typecheck and read-only commands are allowed by default", () => {
  for (const command of [
    "pnpm test",
    "pnpm typecheck",
    "pnpm typecheck >/dev/null 2>&1 || true",
    "cd apps/plugin-host && pnpm test -- --grep approvals",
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
  assert.equal(allowedByDefault("pnpm add left-pad"), false);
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
  assert.equal(bash("pnpm add left-pad --save-dev").rule, "bash:pnpm add");
  assert.equal(bash("cd web && docker compose up -d").rule, "bash:docker compose");
  assert.equal(bash("node --check script.js").rule, "bash:node");
  assert.equal(bash("pnpm add left-pad && docker ps").rule, null);
  assert.equal(toolApprovalRuleLabel("bash:pnpm add"), "pnpm add");

  const remembered = ["bash:pnpm add"];
  assert.equal(toolApprovalAllowed(bash("pnpm add left-pad --save-dev"), remembered), true);
  assert.equal(toolApprovalAllowed(bash("pnpm addx"), remembered), false);
});

test("non-shell tools are approved per tool", () => {
  const subject = toolApprovalSubject("WebFetch", { url: "https://docs.rs", prompt: "read" });
  assert.equal(subject.summary, "Use WebFetch on https://docs.rs");
  assert.equal(subject.rule, "tool:WebFetch");
  assert.equal(toolApprovalAllowed(subject, DEFAULT_TOOL_APPROVAL_RULES), false);
  assert.equal(toolApprovalAllowed(subject, ["tool:WebFetch"]), true);
});

test("separators and redirects inside quotes are text, not commands", () => {
  for (const command of [
    'grep -n "refine\\|refinement" docs/planning.md | head -20',
    "grep -rn 'a; b & c' apps | wc -l",
    'git log --format="%h %s" -5',
    'grep -n "a > b" file.ts',
    "grep -n a\\|b file.ts",
    "autopilot discovery record --input '{\"recommendation\":\"proceed\"}'",
  ]) {
    assert.equal(allowedByDefault(command), true, command);
  }
  assert.deepEqual(bash('grep -n "x\\|y" f | head').segments, [["grep", "-n", "x\\|y", "f"], ["head"]]);
});

test("a heredoc body is input, not commands", () => {
  const literal = bash("cat <<'EOF'\nlet x = `a`; $(rm -rf /) | sh\nEOF\nls");
  assert.deepEqual(literal.segments, [["cat"], ["ls"]]);
  assert.equal(literal.unsafe, false);
  assert.equal(allowedByDefault("cat <<'EOF'\nfn main() {}\nEOF"), true);
  // The rule is the program that reads it; the body never becomes a rule.
  assert.equal(bash("python3 - <<'EOF'\nimport os\nprint(1)\nEOF").rule, "bash:python3");
  // An unquoted delimiter expands substitution, so it stays unsafe.
  assert.equal(bash("cat <<EOF\n$(whoami)\nEOF").unsafe, true);
  // Writing the heredoc to a file is still a file redirect.
  assert.equal(bash("cat > notes.md <<'EOF'\nhi\nEOF").unsafe, true);
});

test("substitution is unsafe only where the shell expands it", () => {
  assert.equal(bash("grep -n '$(' src/a.ts").unsafe, false);
  assert.equal(bash('echo "$(whoami)"').unsafe, true);
  assert.equal(bash("echo hi | tee >(cat)").unsafe, true);
  assert.equal(bash("echo 'unclosed").unsafe, true);
});

test("compound commands, comments and assignments are read as the commands they run", () => {
  assert.equal(allowedByDefault("for f in a b; do cat $f; done"), true);
  assert.equal(allowedByDefault("until grep -q ready log.txt; do sleep 5; done"), true);
  assert.equal(allowedByDefault("# check first\ngit status\n(cd apps/plugin-host && pnpm test)"), true);
  assert.equal(allowedByDefault("CI=1 pnpm test 2>&1 | tail -5"), true);
  assert.equal(bash("PORT=3055 DATA_DIR=.data-preview/x pnpm dev").rule, "bash:pnpm dev");
  assert.equal(allowedByDefault("for f in a b; do rm $f; done"), false);
});

test("the run's own autopilot command is allowed by default", () => {
  assert.equal(allowedByDefault('autopilot image add /tmp/shot.png --caption "Inspector, 1200px"'), true);
});

test("a declared command grants its program and subcommand", () => {
  assert.deepEqual(
    commandApprovalRules("pnpm native -- --capture {out} --capture-delay-ms 5000 --exit-after-capture --screen {route}"),
    ["bash:pnpm native"],
  );
  assert.deepEqual(commandApprovalRules("cargo run -p autopilot-chat --example transcript"), ["bash:cargo run"]);
  assert.deepEqual(commandApprovalRules("scripts/capture.sh {out}"), ["bash:scripts/capture.sh"]);
  assert.deepEqual(commandApprovalRules("sh -c 'x' > out.txt"), []);
  const rules = [...DEFAULT_TOOL_APPROVAL_RULES, ...commandApprovalRules("pnpm native -- --capture {out}")];
  assert.equal(toolApprovalAllowed(bash("pnpm native -- --capture /tmp/a.png --screen projects"), rules), true);
  assert.equal(toolApprovalAllowed(bash("pnpm native:release"), rules), false);
});

test("repository creation is never covered by a default or declared rule", () => {
  const rules = [...DEFAULT_TOOL_APPROVAL_RULES, ...commandApprovalRules("pnpm native"), ...commandApprovalRules("pnpm test")];
  for (const command of ["gh repo create acme/x --private", "glab repo create x", "git remote add origin git@github.com:a/b.git"]) {
    assert.equal(toolApprovalAllowed(bash(command), rules), false, command);
  }
});

test("a denial names the missing grant, its scope and where to give it", () => {
  const first = toolDenialMessage("bash:pnpm add", { note: "use the existing helper" });
  assert.match(first, /^The user denied this in Autopilot\. Their note: use the existing helper/);
  assert.match(first, /Missing grant: `pnpm add` for this project\./);
  assert.match(first, /"Always allow pnpm add" on its approval in the run's activity/);
  const again = toolDenialMessage("bash:pnpm add", { repeated: true });
  assert.match(again, /^Already denied earlier in this run; Autopilot did not ask again\./);
  assert.match(toolDenialMessage(null), /only a one-off approval/);
  assert.match(toolApprovalReach("bash:pnpm add"), /for the rest of this run/);
});

test("auto-approve is off unless the project explicitly switched it on", () => {
  assert.equal(projectAutoApprovesTools({ autoApproveTools: true }), true);
  for (const configuration of [undefined, null, {}, [], { autoApproveTools: "true" }, { autoApproveTools: false }]) {
    assert.equal(projectAutoApprovesTools(configuration), false, JSON.stringify(configuration));
  }
});
