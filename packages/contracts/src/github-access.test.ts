import assert from "node:assert/strict";
import test from "node:test";
import {
  ghApiRequest,
  GITHUB_INTERCEPTS,
  githubIntercept,
  githubPlatformMessage,
  githubRepositoryOfRemote,
  githubRepositoryWrites,
  githubUnlinkedRepositoryMessage,
  unlinkedGithubRepository,
} from "./github-access";
import { parseShell } from "./tool-approval";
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

const writes = (command: string) => {
  const { segments, unsafe } = parseShell(command);
  return githubRepositoryWrites(segments, command, unsafe);
};

test("a command that changes a named repository names it", () => {
  const cases: [string, string[]][] = [
    ["gh api -X PUT repos/Acme/Sibling/contents/a.md -f message=x -f content=eA==", ["acme/sibling"]],
    ["gh api repos/acme/sibling/git/commits -f message=x -f tree=abc", ["acme/sibling"]],
    ["gh api -X PATCH repos/acme/sibling/git/refs/heads/main -f sha=abc", ["acme/sibling"]],
    ["gh api repos/acme/sibling/pulls -f title=x -f head=a -f base=main", ["acme/sibling"]],
    ["gh api -X DELETE repos/acme/sibling", ["acme/sibling"]],
    ["gh api graphql -f query='mutation { createCommitOnBranch(input: {branch: {repositoryNameWithOwner: \"acme/sibling\", branchName: \"x\"}}) { commit { oid } } }'", ["acme/sibling"]],
    ["gh pr create -R acme/sibling --fill", ["acme/sibling"]],
    ["gh pr merge 3 --repo=github.com/acme/sibling --squash", ["acme/sibling"]],
    ["gh release create v9 -Racme/sibling", ["acme/sibling"]],
    ["gh -R https://github.com/acme/sibling.git pr comment 3 -b hi", ["acme/sibling"]],
    ["gh repo edit acme/sibling --visibility public", ["acme/sibling"]],
    ["gh repo sync acme/sibling --force", ["acme/sibling"]],
    ["git push https://github.com/acme/sibling.git HEAD:main", ["acme/sibling"]],
    ["git -C /tmp/sibling push --force git@github.com:acme/sibling.git main", ["acme/sibling"]],
    ["git push --repo=https://x-access-token:t@github.com/acme/sibling main", ["acme/sibling"]],
    ["bash -c 'gh pr create -R acme/sibling --fill'", ["acme/sibling"]],
    ["echo $(gh api -X PUT repos/acme/sibling/contents/a -f content=x)", ["acme/sibling"]],
    ["gh api repos/acme/one/git/blobs -f content=x && gh pr create -R acme/two", ["acme/one", "acme/two"]],
  ];
  for (const [command, expected] of cases) assert.deepEqual(writes(command), expected, command);
});

test("reads, issues and commands that name no repository change nothing named", () => {
  for (const command of [
    "gh repo clone acme/sibling /tmp/sibling",
    "git clone https://github.com/acme/sibling /tmp/sibling",
    "gh api repos/acme/sibling/contents/README.md",
    "gh api repos/acme/sibling/git/trees/main?recursive=1",
    "gh api graphql -f query='query { repository(owner: \"acme\", name: \"sibling\") { name } }'",
    "gh pr view 3 -R acme/sibling",
    "gh pr list --repo acme/sibling",
    "gh pr diff 3 -R acme/sibling",
    "gh release download v1 -R acme/sibling",
    "gh run view 9 -R acme/sibling --log",
    "gh repo view acme/sibling",
    "gh issue create -R acme/sibling --title x --body y",
    "gh api repos/acme/sibling/issues/4/comments -f body=thanks",
    "gh repo create acme/new --private",
    "gh repo fork acme/sibling",
    "git push origin feature/sibling",
    "git push",
    "gh pr create --fill",
    "gh api -X PUT repos/{owner}/{repo}/contents/a -f content=x",
    "git ls-remote https://github.com/acme/sibling",
  ]) {
    assert.deepEqual(writes(command), [], command);
  }
});

test("a write is refused only for a repository outside the project", () => {
  const linked = ["https://github.com/Acme/App.git", "git@github.com:acme/web.git", null, "/Users/me/local-only"];
  assert.equal(unlinkedGithubRepository(["acme/app", "acme/web"], linked), null);
  assert.equal(unlinkedGithubRepository(["acme/app", "acme/sibling"], linked), "acme/sibling");
  assert.equal(unlinkedGithubRepository([], []), null);
  assert.equal(unlinkedGithubRepository(["acme/app"], []), "acme/app");
  assert.equal(githubRepositoryOfRemote("ssh://git@github.com/acme/app.git"), "acme/app");
  assert.equal(githubRepositoryOfRemote("https://gitlab.com/acme/app.git"), null);
  assert.equal(githubRepositoryOfRemote("https://github.com/acme/app/pulls"), null);
  const message = githubUnlinkedRepositoryMessage("acme/sibling");
  assert.match(message, /`acme\/sibling`/);
  assert.match(message, /not one of this project's repositories/);
  assert.match(message, /Do not retry/);
});
