import type { DesignHandoffReference } from "./design-review";

/**
 * The portable pull-request contract.
 *
 * Every LLM adapter receives this same text in its prompt, so an agent does not
 * have to discover the rules from whichever harness happens to be running. The
 * checked-in copy at `skills/pull-request/SKILL.md` is the human/agent-discoverable
 * mirror; a test keeps the two from drifting.
 */
export interface AgentPromptInput {
  title: string;
  objective: string;
  worktree: string;
  /** The run branch this agent is working on. */
  branch: string;
  /** The branch the workstream will merge into (main, master, …). */
  baseBranch?: string;
  /** The workstream branch this run branch was forked from. */
  workstreamBranch?: string;
  /** The approved, pinned design this ticket must implement, when one is attached. */
  design?: DesignHandoffReference | null;
}

/**
 * Tell the worker which design version is authoritative and how to read it.
 *
 * The reference points at the materialised pinned artifact. It deliberately
 * does not restate the spec: the design review record is the source of truth,
 * and the file is a read-only snapshot of the one approved version.
 */
export const DESIGN_MOCK_RULE =
  "The visual mock is the design the reviewer chose. Read it too and match its layout, placement, labels and states; where the written spec and the mock disagree, the mock wins.";

export const DESIGN_DEVIATION_RULE =
  'If you cannot build this design as shown, stop and report what blocks it; do not ship a design of your own in its place. In the pull request, state every difference from the design as "Design deviations" under Risks and follow-ups, or write "Design deviations: none".';

export function designHandoffSection(design: DesignHandoffReference | null | undefined): string {
  if (!design) return "";
  return [
    "## Pinned design (authoritative)",
    "",
    "This ticket has an approved, pinned design. Implement exactly this version; do not substitute a draft or a later run.",
    "",
    `- Design review: \`${design.reviewId}\``,
    `- Pinned version: **${design.version}** (\`${design.versionId}\`) — authoritative`,
    `- Title: ${design.title}`,
    `- Mode: \`${design.mode}\``,
    `- Location: \`${design.path}\``,
    ...(design.mock ? [`- Visual mock: \`${design.mock.path}\``] : []),
    "",
    "The design review record is the source of truth. The location above is that exact pinned version materialised read-only for this worktree; read it with your file-reading tool before planning implementation. Do not edit or replace it.",
    ...(design.mock ? ["", DESIGN_MOCK_RULE] : []),
    "",
    DESIGN_DEVIATION_RULE,
  ].join("\n");
}

export const PULL_REQUEST_SKILL = `# Pull request skill

Autopilot's contract for every agent run. It is harness-neutral: Claude Code,
Codex, OpenCode, Grok, Antigravity and DSH all receive it in their prompt.

## The one rule

Your branch is yours; the base branch and the hand-off are the platform's. You
own the change, the evidence and the pull request text.

Use standard git on your workstream branch: commit, fetch, merge the latest
base into it (a real merge commit), rebase, reset, resolve conflicts, move its
head. The platform keeps only what must go through it, each for a reason:

- Pushing: the platform pushes your branch when the run finishes, leased on
  the head it fetched, and records what it pushed. Do not git push.
- The base branch and other branches: every change to main (or the base
  branch) goes through the pull request, and other branches belong to other
  workstreams. Do not commit to, move or push them, and stay on your branch.
- The pull request: do not open or merge it with gh, glab or the provider API.
  The platform opens it and reports its URL when the run finishes.

## 1. Start from the latest base

The platform creates the workstream from the latest base (origin/<base-branch>
when a remote exists), and this run's worktree from that workstream branch.
Treat that checkout as the only starting point:

- Never start from a stale local main, the primary checkout, or another agent's
  worktree.
- Do not switch branches. Your branch is the review unit.
- To see or bring in the latest base, fetch it: git fetch origin <base>.
  If origin/<base> is missing, say so instead of guessing.

One workstream produces one branch and one pull request. Do not open a second
pull request for the same workstream.

## 2. Parallel work uses worktrees, never shared checkouts

Git refuses two checkouts of one branch. If you delegate to subagents:

- Give each subagent its own worktree and its own branch, created from your
  current HEAD:
      git worktree add .autopilot/worktrees/<name> -b sub/<name> HEAD
- Keep sub-worktrees under .autopilot/ and exclude that directory first:
      printf '\\n.autopilot/\\n' >> "$(git rev-parse --path-format=absolute --git-path info/exclude)"
  It is scratch and is never committed. The platform also excludes it from the
  commit defensively.
- A sub-worktree is scratch: bring its result into your branch by merging,
  cherry-picking or applying it as a diff, whichever reads best.
- Remove every sub-worktree and scratch branch before you finish, and leave no
  subagent work behind.
- Never let two agents share one worktree or one branch. If work cannot be
  separated onto its own branch, do it serially.

Independent tasks get their own workstream and worktree, not a sub-worktree.

## 3. Keep the diff reviewable

- Work only inside the current worktree. Do not edit .git by hand, remotes or
  other agents' files. Do not use git stash: the stash is shared by every
  worktree of the repository; make a temporary commit instead.
- Change only what the task needs. Do not revert or reformat unrelated code.
- Never add secrets, tokens, credentials, build output or editor state.
- Keep generated files out of the diff unless the repository tracks them.

## 4. Verify before hand-off

- Run the checks the repository already defines: its test command, typecheck,
  lint and build. Do not invent commands.
- A check you did not run is not passing. Record the exact command and result.
- Add or update tests for new behaviour. A bug fix needs a test that fails
  before the fix and passes after it.
- If a check was already failing, separate that pre-existing failure from a new
  one and give the evidence.
- Before finishing, prove the branch does not conflict with the latest base:
      git fetch origin <base>
      git merge-tree --write-tree HEAD origin/<base>
  Exit 1 means the pull request would conflict; any other non-zero exit means
  the check could not run, so report that instead of guessing. Resolve a real
  overlap by merging the base into your branch (git merge origin/<base>),
  rerun the affected checks and repeat. If the conflict cannot be resolved
  without touching commits you do not own, stop and report the exact files.

## 5. Write the pull request

The platform opens the pull request. You provide the title and description.

Title: imperative, at most 72 characters, the outcome rather than the process.

Body:

    ## What changed
    ...
    ## Why
    ...
    ## Verification
    - command - result
    ## Risks and follow-ups
    ...

Rules:

- Describe only what you actually changed and verified.
- Never write "all tests pass" for a check that did not run.
- Do not add "Generated with ..." attribution.
- Do not claim the pull request exists until the platform reports its URL.

When the run provides the platform's pull request hand-off command, run it
exactly once as your final action:

    autopilot pr open --title "<concise title>" --body "<what changed and why>"

That command hands the title and body to the platform; it does not push or
create the pull request itself. If it is not available, end with the same title
and body in your final message and say the pull request was not opened. Never
fall back to gh, glab or a manual push.

## 6. Definition of done

Work is not done when the code compiles. It is done only when all of these hold:

- [ ] the change is complete, scoped and inside the worktree;
- [ ] the platform has committed it and pushed the branch to the remote;
- [ ] the pull request is open against the correct base branch;
- [ ] the pull request has no merge conflicts with the latest base;
- [ ] required checks are green, or every failure is explained as pre-existing
      with evidence;
- [ ] the description covers what changed, why, how it was verified and what
      risk remains;
- [ ] the diff contains no secrets and no unrelated files.

Items 2 to 4 are the platform's hand-off; you cannot mark them done yourself.
Report the pull request URL only when the platform gives it to you.

You cannot merge. Merging is a human decision. Never disable, skip or weaken a
check to make a pull request look green.

## 7. When something is blocked

- Conflicts: fetch the base, merge it into your branch, resolve the overlap,
  rerun the affected checks and re-check with merge-tree.
- Base moved: repeat the same check. Prefer merging the base to rebasing once
  someone may have reviewed the branch, so their review still applies.
- Red check: fix it, or report the exact failing command and output. Do not call
  it flaky without evidence.
- No remote or no credentials: stop and report the blocker. Do not invent a
  remote or push somewhere else.
- Pull request already open: keep working on the same branch; never open a
  duplicate.

If you cannot satisfy this contract, say which item is unmet and why. An honest
blocked hand-off is better than a false "done".
`;

/**
 * Compose the prompt handed to a harness.
 *
 * The workspace facts are pinned first so an agent cannot mistake the shared
 * checkout or another worktree for its own. The contract follows verbatim.
 */
export function composeAgentPrompt(input: AgentPromptInput): string {
  const baseBranch = input.baseBranch?.trim() || "main";
  const workstreamBranch = input.workstreamBranch?.trim() || input.branch;
  const objective = input.objective?.trim() || "Complete the task described above.";
  const design = designHandoffSection(input.design);

  return [
    "# Task",
    "",
    input.title,
    "",
    objective,
    ...(design ? ["", design] : []),
    "",
    "## Workspace",
    "",
    `- Worktree: \`${input.worktree}\` (work only here)`,
    `- Run branch: \`${input.branch}\``,
    `- Workstream branch: \`${workstreamBranch}\``,
    `- Target base: \`${baseBranch}\``,
    "",
    `The platform created the workstream from the latest \`origin/${baseBranch}\``,
    `(or the local \`${baseBranch}\` when the repository has no remote), and this`,
    "run's worktree from the workstream branch. Do not start from anywhere else.",
    "",
    PULL_REQUEST_SKILL,
  ].join("\n");
}
