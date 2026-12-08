import assert from "node:assert/strict";
import test from "node:test";
import { ghApiRequest, GITHUB_INTERCEPTS, githubIntercept, githubPlatformMessage } from "./github-access";
import { DEFAULT_TOOL_APPROVAL_RULES, toolApprovalAllowed, toolApprovalSubject } from "./tool-approval";

const bash = (command: string) => toolApprovalSubject("Bash", { command });
const allowedByDefault = (command: string) => toolApprovalAllowed(bash(command), DEFAULT_TOOL_APPROVAL_RULES);

/** GitHub work a run does without any rule beyond the defaults, including what the bug report's run could not do. */
const ALLOWED = [
  "gh pr view 499 --json headRefName,commits",
  "gh pr list --head agent/gh-453-continue-the-snapshot-is-long-032a2",
  "gh pr diff 499",
  "gh pr checks 499",
  "gh pr comment 499 --body 'Rebased'",
  "gh pr edit 499 --add-label ready",
  "gh pr review 499 --comment -b ok",
  "gh issue view 505 --comments",
  "gh issue comment 505 --body done",
  "gh run list --branch main --limit 5",
  "gh run view 123 --log-failed | tail -50",
  "gh run rerun 123 --failed",
  "gh release view v1.2.0",
  "gh secret list",
  "gh auth status",
  "gh repo view kadima-tech/autopilot --json defaultBranchRef",
  "gh api repos/kadima-tech/autopilot/pulls/499",
  "gh api repos/kadima-tech/autopilot/issues/505/comments -f body=thanks",
  "gh api graphql -f query='query { viewer { login } }'",
  "git ls-remote origin agent/gh-453-continue-the-snapshot-is-long-032a2",
  "GH_PAGER=cat gh pr view 499 && git log --oneline -3",
];

test("GitHub work outside the intercept list runs without a new rule", () => {
  for (const command of ALLOWED) {
    assert.equal(bash(command).intercept, null, command);
    assert.equal(allowedByDefault(command), true, command);
  }
});

test("every example in the table is decided by its own entry", () => {
  for (const entry of GITHUB_INTERCEPTS) {
    assert.ok(entry.examples.length > 0, entry.operation);
    assert.ok(entry.why.endsWith("."), `${entry.operation}: its reason is a sentence`);
    assert.equal(entry.handling === "platform", entry.instead !== null, `${entry.operation}: only a platform entry says what to do instead`);
    for (const example of entry.examples) {
      const subject = bash(example);
      const expected = entry.handling === "allow" ? null : entry.operation;
      assert.equal(subject.intercept?.operation ?? null, expected, example);
      if (expected) {
        assert.equal(subject.rule, null, `${example}: no rule can cover it`);
        assert.equal(toolApprovalAllowed(subject, [...DEFAULT_TOOL_APPROVAL_RULES, "bash:gh", "bash:git push"]), false, example);
      }
    }
  }
});

test("a platform-tracked operation is refused with the platform's way to do it", () => {
  const create = bash("gh pr create --fill");
  assert.equal(create.intercept?.handling, "platform");
  assert.match(githubPlatformMessage(create.intercept!), /autopilot pr open/);
  assert.equal(bash("git push origin HEAD").intercept?.handling, "platform");
});

test("a push to main is refused with a clear message, and the run's own git work is not intercepted", () => {
  for (const command of ["git push origin main", "git push origin HEAD:main", "git push -f origin main", "git push origin :refs/heads/master"]) {
    const found = bash(command).intercept;
    assert.equal(found?.operation, "git push to main", command);
    assert.equal(found?.handling, "platform", command);
    assert.match(githubPlatformMessage(found!), /main changes only through the workstream's pull request/, command);
  }
  assert.equal(bash("git push origin HEAD:feature").intercept?.operation, "git push");
  for (const command of ["git fetch origin main", "git merge --no-ff origin/main", "git commit --no-edit", "git rebase origin/main", "git reset --hard HEAD~1", "git merge-base HEAD origin/main"]) {
    assert.equal(bash(command).intercept, null, command);
    assert.equal(allowedByDefault(command), true, command);
  }
});

test("an approval-gated operation is recognised through wrappers, shells and substitutions", () => {
  for (const command of [
    "gh repo delete acme/app --yes",
    "env GH_DEBUG=1 gh repo delete acme/app --yes",
    "timeout 30 git push --force origin feature",
    "/opt/homebrew/bin/gh secret set TOKEN --body x",
    "bash -lc 'gh release delete v1 --yes'",
    "sh -c \"cd x && git push origin :old\"",
    "echo $(gh repo delete acme/app --yes)",
    "git -C ../other push -f",
    "gh -R acme/app repo edit --visibility public",
    "gh repo edit --repo=acme/app --visibility public",
  ]) {
    assert.equal(bash(command).intercept?.handling, "approval", command);
  }
});

test("a compound with both kinds is refused rather than asked", () => {
  assert.equal(bash("gh repo delete x --yes && gh pr create --fill").intercept?.handling, "platform");
  assert.equal(githubIntercept([["ls"]]), null);
});

test("gh api reads its method and endpoint the way gh does", () => {
  assert.deepEqual(ghApiRequest(["repos/a/b/pulls"]), { method: "GET", path: "repos/a/b/pulls" });
  assert.deepEqual(ghApiRequest(["/repos/a/b/pulls?state=open", "--jq", ".[]"]), { method: "GET", path: "repos/a/b/pulls" });
  assert.deepEqual(ghApiRequest(["repos/a/b/pulls", "-f", "title=x"]), { method: "POST", path: "repos/a/b/pulls" });
  assert.deepEqual(ghApiRequest(["-XPATCH", "repos/a/b"]), { method: "PATCH", path: "repos/a/b" });
  assert.deepEqual(ghApiRequest(["--method=delete", "repos/a/b"]), { method: "DELETE", path: "repos/a/b" });
  assert.deepEqual(ghApiRequest(["graphql", "-f", "query=mutation { x }"]), { method: "MUTATION", path: "graphql" });
  assert.deepEqual(ghApiRequest(["graphql", "-f", "query=query { x }"]), { method: "QUERY", path: "graphql" });
});
