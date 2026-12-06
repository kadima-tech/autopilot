import assert from "node:assert/strict";
import test from "node:test";
import { DISCOVERY_INSTRUCTIONS, assessDiscovery, type DiscoverySnapshot } from "./assess";

function repo(over: Partial<DiscoverySnapshot["repositories"][number]> = {}): DiscoverySnapshot["repositories"][number] {
  return { id: "repo_api", name: "api", read: "read", unreadReason: null, ci: "green", contracts: "ok", ...over };
}

function snap(over: Partial<DiscoverySnapshot> = {}): DiscoverySnapshot {
  return {
    package: {
      id: "ptask_1",
      title: "Queue webhooks",
      objective: "Deliver through the queue.",
      bug: false,
      kind: "engineering",
      repoId: "repo_api",
      requestedRepoName: null,
    },
    repositories: [repo()],
    inspected: ["apps/plugin-host/src/domain/discovery.ts"],
    couldNotInspect: [],
    summary: "The queue is local to the api repository.",
    risks: ["The queue has no retry yet."],
    questions: [],
    dependencies: [],
    conflicts: [],
    gaps: [],
    touches: [],
    proposal: null,
    design: { status: "not_required" },
    reproduction: null,
    options: [],
    ...over,
  };
}

function outcome(input: DiscoverySnapshot) {
  const judged = assessDiscovery(input);
  if (!judged.ok) throw new Error(judged.error);
  return judged.outcome;
}

test("a verified package in one repository is ready for that repository", () => {
  const judged = outcome(snap());
  assert.equal(judged.verdict, "ready");
  assert.equal(judged.brief?.repoId, "repo_api");
  assert.equal(judged.brief?.repoName, "api");
  assert.deepEqual(judged.brief?.risks, ["The queue has no retry yet."]);
  assert.equal(judged.children, null);
});

test("a repository the project lacks blocks with the request to link it", () => {
  const judged = outcome(
    snap({
      gaps: [
        {
          kind: "repository",
          summary: "The work needs kadima-tech/autopilot-web.",
          unblock: "Link kadima-tech/autopilot-web.",
          request: { kind: "repository", forge: "github", fullName: "kadima-tech/autopilot-web" },
        },
      ],
    }),
  );
  assert.equal(judged.verdict, "blocked");
  assert.deepEqual(judged.blockers[0]?.request, { kind: "repository", forge: "github", fullName: "kadima-tech/autopilot-web" });
});

test("a missing credential blocks with the value to request", () => {
  const request = { kind: "config", key: "STRIPE_API_KEY", name: "Stripe API key", purpose: "Charge cards", scope: "project", secret: true } as const;
  const judged = outcome(snap({ gaps: [{ kind: "credential", summary: "No Stripe key.", unblock: "Supply the key.", request }] }));
  assert.equal(judged.verdict, "blocked");
  assert.deepEqual(judged.blockers[0]?.request, request);
});

test("a request that does not fit its gap is refused", () => {
  const judged = assessDiscovery(
    snap({ gaps: [{ kind: "decision", summary: "Which one?", unblock: null, request: { kind: "repository", forge: "github", fullName: "a/b" } }] }),
  );
  assert.equal(judged.ok, false);
});

test("the only repository is the target when the package names none", () => {
  const judged = outcome(snap({ package: { ...snap().package, repoId: null } }));
  assert.equal(judged.verdict, "ready");
  assert.equal(judged.brief?.repoName, "api");
});

test("a touch picks the repository when the project has several", () => {
  const judged = outcome(
    snap({
      package: { ...snap().package, repoId: null },
      repositories: [repo(), repo({ id: "repo_web", name: "web" })],
      touches: [{ repoId: "repo_web", summary: "The form lives in web.", dependsOnRepoIds: [] }],
    }),
  );
  assert.equal(judged.verdict, "ready");
  assert.equal(judged.brief?.repoId, "repo_web");
});

test("an unread repository blocks even when the named target was read", () => {
  const judged = outcome(
    snap({
      repositories: [repo(), repo({ id: "repo_web", name: "web", read: "unreadable", unreadReason: "The GitHub token was declined." })],
    }),
  );
  assert.equal(judged.verdict, "blocked");
  assert.ok(judged.blockers.some((item) => item.code === "repo_unreadable" && /web/.test(item.summary)));
  assert.match(judged.blockers.find((item) => item.code === "repo_unreadable")?.unblock ?? "", /Grant read access to web/);
});

test("red or unreadable CI is mentioned and does not block, on the target or elsewhere", () => {
  const red = outcome(snap({ repositories: [repo({ ci: "red" })] }));
  assert.equal(red.verdict, "ready");
  assert.ok(red.brief?.risks.some((risk) => /api/.test(risk) && /red/.test(risk)));
  assert.equal(red.blockers.length, 0);

  const unread = outcome(snap({ repositories: [repo({ ci: "unknown" })] }));
  assert.equal(unread.verdict, "ready");
  assert.ok(unread.brief?.risks.some((risk) => /could not be read/.test(risk)));

  const elsewhere = outcome(snap({ repositories: [repo(), repo({ id: "repo_web", name: "web", ci: "red" })] }));
  assert.equal(elsewhere.verdict, "ready");
  assert.ok(elsewhere.brief?.risks.some((risk) => /web/.test(risk) && /red/.test(risk)));
});

test("a repository with no CI check is ready", () => {
  assert.equal(outcome(snap({ repositories: [repo({ ci: "none", contracts: "none" })] })).verdict, "ready");
});

test("broken contracts on the target block", () => {
  const judged = outcome(snap({ repositories: [repo({ contracts: "broken" })] }));
  assert.equal(judged.verdict, "blocked");
  assert.equal(judged.blockers[0]?.code, "contracts_broken");
});

test("pending CI is recorded and does not block", () => {
  const judged = outcome(snap({ repositories: [repo({ ci: "pending" })] }));
  assert.equal(judged.verdict, "ready");
  assert.ok(judged.brief?.risks.some((risk) => /has not finished/.test(risk)));
});

test("a blocking dependency stops the package and names what finishes it", () => {
  const judged = outcome(
    snap({
      dependencies: [{ id: "ptask_9", title: "Auth tokens", kind: "ticket", blocks: true, repoId: null }],
    }),
  );
  assert.equal(judged.verdict, "blocked");
  assert.match(judged.headline, /Auth tokens/);
  assert.match(judged.blockers[0]?.unblock ?? "", /Finish Auth tokens/);
});

test("work in flight that does not block is named on the brief", () => {
  const judged = outcome(
    snap({
      dependencies: [{ id: "ptask_9", title: "Auth tokens", kind: "ticket", blocks: false, repoId: null }],
    }),
  );
  assert.equal(judged.verdict, "ready");
  assert.deepEqual(judged.brief?.related, ["Auth tokens"]);
});

test("a missing or unfinished design blocks, and an open design question needs a person", () => {
  assert.equal(outcome(snap({ design: { status: "missing" } })).blockers[0]?.code, "design_missing");
  const pending = outcome(
    snap({ design: { status: "in_progress", designTaskId: "ptask_d", designTaskTitle: "Queue layout", stage: "critique" } }),
  );
  assert.match(pending.headline, /Queue layout/);
  assert.equal(outcome(snap({ design: { status: "unknown" } })).verdict, "needs_human");
  assert.equal(outcome(snap({ design: { status: "approved" } })).verdict, "ready");
  assert.equal(outcome(snap({ design: { status: "skipped" } })).verdict, "ready");
});

test("a credential with an unblock blocks, and a decision needs a person", () => {
  const credential = outcome(
    snap({ gaps: [{ kind: "credential", summary: "GitHub is not connected.", unblock: "Connect GitHub on the project's Integrations tab." }] }),
  );
  assert.equal(credential.verdict, "blocked");
  assert.equal(credential.blockers[0]?.code, "credential");
  const decision = outcome(snap({ gaps: [{ kind: "decision", summary: "Ship the queue before or after the rewrite?", unblock: null }] }));
  assert.equal(decision.verdict, "needs_human");
  assert.deepEqual(decision.questions, ["Ship the queue before or after the rewrite?"]);
});

test("work in two repositories becomes one package per repository", () => {
  const judged = outcome(
    snap({
      package: { ...snap().package, repoId: null },
      repositories: [repo(), repo({ id: "repo_web", name: "web" })],
      touches: [
        { repoId: "repo_api", summary: "The job lives in api.", dependsOnRepoIds: [] },
        { repoId: "repo_web", summary: "The form lives in web.", dependsOnRepoIds: ["repo_api"] },
      ],
    }),
  );
  assert.equal(judged.verdict, "split");
  assert.deepEqual(
    judged.children?.map((child) => [child.repoName, child.dependsOn]),
    [
      ["api", []],
      ["web", [judged.children![0]!.title]],
    ],
  );
});

test("an explicit proposal is the split, including two packages in one repository", () => {
  const judged = outcome(
    snap({
      proposal: {
        reason: "The migration and the reader can land apart.",
        packages: [
          { title: "Write the new table", summary: "Schema only.", risk: "Removes the migration risk.", repoId: "repo_api", dependsOn: [] },
          { title: "Read from the new table", summary: "Switch the loader.", risk: "Removes the cutover risk.", repoId: "repo_api", dependsOn: ["Write the new table"] },
        ],
      },
    }),
  );
  assert.equal(judged.verdict, "split");
  assert.equal(judged.headline, "The migration and the reader can land apart.");
  assert.equal(judged.children?.[1]?.dependsOn[0], "Write the new table");
});

test("a proposal that names a repository the project does not have is blocked", () => {
  const judged = outcome(
    snap({
      proposal: {
        reason: "Split.",
        packages: [
          { title: "Api", summary: "Api.", risk: "Api risk.", repoId: "repo_api", dependsOn: [] },
          { title: "Missing", summary: "Elsewhere.", risk: "Other risk.", repoId: "repo_other", dependsOn: [] },
        ],
      },
    }),
  );
  assert.equal(judged.verdict, "blocked");
  assert.equal(judged.blockers[0]?.code, "repo_missing");
});

test("a proposed split that skips a touched repository needs a person", () => {
  const judged = outcome(
    snap({
      repositories: [repo(), repo({ id: "repo_web", name: "web" })],
      touches: [
        { repoId: "repo_api", summary: "Api.", dependsOnRepoIds: [] },
        { repoId: "repo_web", summary: "Web.", dependsOnRepoIds: [] },
      ],
      proposal: {
        reason: "Only api.",
        packages: [
          { title: "One", summary: "One.", risk: "One.", repoId: "repo_api", dependsOn: [] },
          { title: "Two", summary: "Two.", risk: "Two.", repoId: "repo_api", dependsOn: [] },
        ],
      },
    }),
  );
  assert.equal(judged.verdict, "needs_human");
  assert.match(judged.headline, /does not cover web/);
});

test("several repositories and no target needs a person, and a missing name blocks", () => {
  const ambiguous = outcome(
    snap({
      package: { ...snap().package, repoId: null },
      repositories: [repo(), repo({ id: "repo_web", name: "web" })],
    }),
  );
  assert.equal(ambiguous.verdict, "needs_human");
  assert.match(ambiguous.headline, /api, web/);

  const missing = outcome(snap({ package: { ...snap().package, repoId: null, requestedRepoName: "billing" } }));
  assert.equal(missing.verdict, "blocked");
  assert.match(missing.headline, /billing/);
});

test("a project with no repository is blocked", () => {
  const judged = outcome(snap({ package: { ...snap().package, repoId: null }, repositories: [] }));
  assert.equal(judged.verdict, "blocked");
  assert.equal(judged.blockers[0]?.code, "repo_absent");
});

test("a bug is blocked until it is reproduced, and the brief keeps the reproduction", () => {
  const bug = { ...snap().package, bug: true };
  assert.equal(outcome(snap({ package: bug })).blockers[0]?.code, "bug_unreproduced");
  const ready = outcome(
    snap({
      package: bug,
      reproduction: { how: "test", target: null, command: "pnpm test", observed: "expected 1, got 0" },
    }),
  );
  assert.equal(ready.verdict, "ready");
  assert.equal(ready.brief?.reproduction?.command, "pnpm test");
});

test("the same ticket and overlapping paths block; another worker in the repository does not", () => {
  assert.equal(
    outcome(
      snap({
        conflicts: [{ id: "ws_1", title: "Queue webhooks", kind: "same_ticket", repoId: "repo_api", summary: "A worker is already on this ticket." }],
      }),
    ).verdict,
    "blocked",
  );
  assert.equal(
    outcome(
      snap({
        conflicts: [{ id: "ws_2", title: "Other", kind: "overlapping_paths", repoId: "repo_api", summary: "Other edits the queue." }],
      }),
    ).blockers[0]?.code,
    "conflict",
  );
  const shared = outcome(
    snap({
      conflicts: [{ id: "ws_3", title: "Docs", kind: "same_repo", repoId: "repo_api", summary: "Docs is in flight in api." }],
    }),
  );
  assert.equal(shared.verdict, "ready");
  assert.deepEqual(shared.brief?.related, ["Docs"]);
});

test("an unread repository still blocks, and red CI stays a note beside the withheld split", () => {
  const judged = outcome(
    snap({
      package: { ...snap().package, repoId: null },
      repositories: [repo({ ci: "red" }), repo({ id: "repo_web", name: "web", read: "not_tried" })],
      touches: [
        { repoId: "repo_api", summary: "Api.", dependsOnRepoIds: [] },
        { repoId: "repo_web", summary: "Web.", dependsOnRepoIds: [] },
      ],
      questions: ["Which queue library?"],
    }),
  );
  assert.equal(judged.verdict, "blocked");
  assert.equal(judged.blockers.some((item) => item.code === "ci_red"), false);
  assert.equal(judged.reasons.some((item) => item.code === "ci_red" && item.effect === "note"), true);
  assert.ok(judged.questions.includes("Which queue library?"));
  assert.equal(judged.withheldSplit?.length, 2);
});

test("a design ticket is not judged as engineering work", () => {
  const judged = outcome(snap({ package: { ...snap().package, kind: "design" } }));
  assert.equal(judged.verdict, "needs_human");
  assert.equal(judged.reasons[0]?.code, "design_ticket");
  assert.equal(judged.reasons.length, 1);
});

test("a ready package with no brief is blocked, and an empty inspection is blocked", () => {
  assert.equal(outcome(snap({ summary: "" })).blockers[0]?.code, "brief_missing");
  assert.equal(outcome(snap({ inspected: [] })).blockers.some((item) => item.code === "uninspected"), true);
  assert.equal(outcome(snap({ couldNotInspect: ["the staging queue"] })).verdict, "blocked");
});

test("a cyclic split needs a person", () => {
  const judged = outcome(
    snap({
      repositories: [repo(), repo({ id: "repo_web", name: "web" })],
      touches: [
        { repoId: "repo_api", summary: "Api.", dependsOnRepoIds: ["repo_web"] },
        { repoId: "repo_web", summary: "Web.", dependsOnRepoIds: ["repo_api"] },
      ],
    }),
  );
  assert.equal(judged.verdict, "needs_human");
  assert.equal(judged.reasons.find((item) => item.effect === "needs_human")?.code, "split_cycle");
});

test("malformed input is an error rather than a verdict", () => {
  assert.equal(assessDiscovery({ ...snap(), package: { ...snap().package, title: "  " } }).ok, false);
  const duplicate = assessDiscovery(snap({ repositories: [repo(), repo()] }));
  assert.equal(duplicate.ok, false);
  if (!duplicate.ok) assert.match(duplicate.error, /listed twice/);
  const one = assessDiscovery(
    snap({
      proposal: {
        reason: "Only one.",
        packages: [{ title: "Only", summary: "Only.", risk: "Only.", repoId: "repo_api", dependsOn: [] }],
      },
    }),
  );
  assert.equal(one.ok, false);
  if (!one.ok) assert.match(one.error, /at least two/);
});

test("the same snapshot judges the same way twice", () => {
  const input = snap();
  assert.deepEqual(assessDiscovery(input), assessDiscovery(input));
});

test("the instructions tell the agent to read every repository and not to implement", () => {
  assert.match(DISCOVERY_INSTRUCTIONS, /every repository/i);
  assert.match(DISCOVERY_INSTRUCTIONS, /do not implement/i);
  assert.match(DISCOVERY_INSTRUCTIONS, /choose the verdict/i);
});

test("materially different approaches are options, after a block, a question or a split", () => {
  const options = [
    { title: "Runbook", changes: "Marks it applied.", manualSteps: ["Run migrate resolve"], repositories: [], size: "small" as const, risk: "", violates: [] },
    { title: "Resolve mode", changes: "Adds a resolve mode.", manualSteps: [], repositories: [], size: "medium" as const, risk: "", violates: [] },
  ];
  const offered = outcome(snap({ options }));
  assert.equal(offered.verdict, "options");
  assert.equal(offered.options?.length, 2);
  assert.equal(offered.brief, null, "nothing is handed to engineering before the choice");

  assert.equal(outcome(snap({ options, couldNotInspect: ["the queue"] })).verdict, "blocked");
  assert.equal(outcome(snap({ options, questions: ["Which queue?"] })).verdict, "needs_human");
  assert.equal(outcome(snap({ options: [options[0]!] })).verdict, "ready", "one approach is no choice");
  const malformed = assessDiscovery(snap({ options: [{ title: "No size" } as never, options[1]!] }));
  assert.equal(malformed.ok, false);
});
