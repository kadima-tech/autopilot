# Workstreams that fix the failure the user saw

> **Status:** proposal, 2026-11-23. Nothing implemented.
>
> **Trigger:** the canvas agent's screen capture failed after 2 workstreams
> (`ws_a1cde1137f` "Capture tool not working", #573;
> `ws_2756ccaadf` "Capture tool still fails", #583). Each finished with a
> passing suite and a merged pull request. The user then still saw the
> failure, and the fix was made outside Autopilot (`0f298d40`).

## 1. What happened

| | Attempt 1 (#573) | Attempt 2 (#583) | Outside Autopilot |
|---|---|---|---|
| Error the user saw | "This tool's access has been revoked" | "No local checkout to run it in" | "No checkout … is recorded on a computer that runs Autopilot" |
| Cause found | Canvas turns checked under the `pm` role | Capture ran only on the control plane's disk | No checkout recorded *anywhere* for the repository, and canvas turns have no workstream |
| Was it the real cause? | Yes, the first of three layers | Partly: assumed a recorded checkout existed | Yes |
| Tested against | Unit tests | Unit tests with a mocked recorded checkout | Live DB: `repo_local_sources` held 1 row (another repo); only `rt_mac_studio` was online |
| Run disruptions | ENOSPC on the Mac Studio; 3 interruptions | 2 interruptions (platform and worker restarts) | none |

Attempt 2 said so itself: "I haven't tried it from the canvas against a live
computer". Its own tests passed because they created the recorded checkout
the real installation never had.

## 2. Why the workstreams could not get it right

1. **No view of the live system.** An engineering agent sees the repository,
   not the installation. Nothing let it ask "which computers are online, what
   do they support, what checkouts are recorded for this repository, and what
   did the failing tool call return?" One query answered all of that and
   showed the attempt-2 design could not work. The agent guessed a world
   instead, and wrote its tests for that guess.
2. **No reproduction step.** Discovery records a cause and a plan, but nothing
   asks for the failure to be reproduced first, or for the fix to be shown
   against that same reproduction. "Tests pass" stood in for "the user's
   symptom is gone".
3. **"Done" comes before the fix reaches the user.** A run completes when its
   pull request is recorded. Merge, deploy, worker updates (see the stale Mac
   Studio worker on lan-launcher) and the user's retry all happen later, and
   nothing checks them. The second ticket's only input was the user's
   message, "still fails".
4. **Thin bug context.** The ticket carried the user's text, not the
   structured facts: the caller was a *canvas chat turn* (`workstreamId:
   null`), the tool id, the full error, and the runtimes at the time. Neither
   attempt considered that a canvas turn has no workstream checkout.
5. **Errors that hand work back to the user.** Attempt 2 ended in "choose the
   repository's folder in the project's settings", while the platform could
   already prepare a checkout on any online computer (the Check tab's
   provisioner). No rule says to use platform capabilities before asking the
   user to configure something.
6. **Unstable runs.** Deploying other merges restarted the API under the
   runs, workers restarted, and one runtime's disk filled. Each attempt spent
   part of its budget recovering.

## 3. Proposal

### Phase 1: let agents see the installation (highest value)

A read-only `autopilot diagnose` tool family, granted to engineering runs and
scoped to the run's project:

- `diagnose runtimes`: online state, transport, capabilities
  (`checkoutOnDemand`, `forgeWorkspace`, …), worker commit/version, free disk.
- `diagnose repo`: remote, default branch, `source_path`, recorded checkouts
  per computer, whether the control plane's mirror is current.
- `diagnose failures --surface canvas|chat|workstream --since 1h`: recent
  tool-call errors and failed runs, with caller kind and ids.
- `diagnose call <plugin.tool> '<json>' --as <role>`: replays a tool call
  against the deployed stack as another role would make it (read-only tools
  only, or under a dry-run flag). This is the end-to-end reproduction attempt 2 lacked.

Secrets never appear: the output has ids, names, states and error text.

### Phase 2: reproduce first, and prove the fix the same way

- For a ticket classed as a bug, discovery gains a required field:
  **Reproduction**. That is how the reported failure was observed (a `diagnose
  call`, a command, a test that fails before the change), or why it can't be
  reproduced, which surfaces as an attention item instead of a guess.
- The hand-off must show the same reproduction passing. A unit test that
  mocks the condition under question doesn't count on its own.
- AGENTS.md gets the rule from §2.5: before an error tells the user to
  configure something, check that the platform can't do it itself, and say
  in the PR why it can't.

### Phase 3: a fix is done when the user's symptom is gone

- The ticket goes to **awaiting confirmation** when its pull request merges,
  not to done.
- Once the deploy carrying the merge is live (the CI run reports it), the
  platform replays the recorded reproduction against the deployed stack. A
  pass closes the ticket. A fail reopens it with the new output attached,
  so the next attempt starts from evidence and not from "still fails".
- Workers report their commit (the follow-up offered for the stale Mac Studio
  worker). A replay that needs a worker change waits until the worker that
  will run it is on that commit, and says which computer is behind.

### Phase 4: structured bug context

When the user reports a failure from an agent's message, a tool error or a
failed run, the ticket carries the surface and caller kind, tool id, full
error, project, repository, and a snapshot of `diagnose runtimes`. A follow-up
ticket ("still fails") links the earlier attempts' PRs and their
reproductions, so the next agent sees which layers are already fixed.

### Phase 5: escalate the second failure

A second ticket on the same symptom goes to an investigation run first. That
run has a higher effort level, must use `diagnose`, and writes a short
"why the earlier fixes didn't hold" note before any code. The note goes on
the ticket, where the user can read it.

### Alongside: fewer disrupted runs

- The API drains: a deploy waits for, or hands over, in-flight tool calls and
  leases instead of interrupting them.
- A runtime with low disk stops taking leases and raises an attention item,
  instead of failing mid-run with ENOSPC.

## 4. Order and size

| Phase | Size | Depends on |
|---|---|---|
| 1 `diagnose` (runtimes, repo, failures) | M | — |
| 1 `diagnose call` | M | role-scoped tool replay |
| 2 Reproduction in discovery + AGENTS.md rule | S | 1 |
| 3 Awaiting confirmation + replay after deploy | L | 1, 2, worker version reporting |
| 4 Structured bug context | S–M | 1 |
| 5 Escalation | S | 2, 4 |
| Drain + disk guard | M | — |

Phases 1 and 2 alone would have caught this case: one `diagnose repo` call
shows no recorded checkout, and a required reproduction would have exercised
the canvas turn's real path.
