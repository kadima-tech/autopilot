# Core Components

> Derived from *AI Agent Control Center — Product + Engineering Blueprint v0.3*.
> This document is the reduction, not a summary: it separates what the system is
> *made of* from what the system *does*, and it ranks by blast radius rather than
> by document order.

## The test for "critical"

A component is critical if **designing it wrong forces a rewrite of the layers above it**,
not if it appears early in the plan.

By that test, the blueprint's Phase 0 (inventory the Pi, ARM64 images, Portainer stack,
backups) is *not* critical-path. It is real work, but it is parallel infrastructure:
being late to the Pi costs days, being wrong about leases and event ordering costs a
rewrite. Phase ordering in the source doc is a *delivery* order; this is a *risk* order.

Two outcomes we are buying with this ordering:

1. A task survives the browser that created it. (Persistence + execution)
2. A user can tell what needs them without opening anything. (Attention)

Everything else — Jev, project cockpit, previews, MCP, mobile — is surface area over
those two.

---

## Invariants

Not components. Rules that cost nothing to adopt now and are expensive to retrofit.
If we hold only these six things, we can be sloppy about almost everything else.

| # | Invariant | Consequence if violated |
|---|---|---|
| I1 | **One write path.** Commands produce events; state is a projection of events. No code path updates `run.status` directly. | Status, history, and "why is this in Needs Action?" drift apart permanently. |
| I2 | **Idempotency everywhere, fencing on leases.** Every mutating request carries a client key. Every lease carries an epoch. | Duplicate tasks on retry; zombie workers overwriting live runs. |
| I3 | **Provenance on every displayed value** — `reported` / `estimated` / `unknown`. | Fabricated percentages and fake availability badges leak into the UI and get trusted. |
| I4 | **Capability negotiation, never assumption.** Adapters and runtimes *declare*; "unsupported" is a first-class value, not an absent field. | Silent feature-faking; every harness becomes a special case. |
| I5 | **Secrets never transit the control plane.** Credentials live worker-side. | Provider-compliance breach, and the control plane becomes a vault we must harden. |
| I6 | **Sequence numbers define order, not timestamps.** Ordering is per-stream and monotonic. | Clock skew across workers reorders history; reconnect replay is non-deterministic. |

---

## The spine

Seven components. Each one owns a single conceptual boundary; nothing below is
meaningful without the ones above it.

| # | Component | Owns | Load-bearing because | "Fundamentally working" means |
|---|---|---|---|---|
| C1 | **Domain & event model** | Postgres schema + event taxonomy | Every read and write in the system resolves here | Replaying events 0..N reproduces identical derived state |
| C2 | **Control plane API + durable stream** | Commands, idempotency, ordered events, cursor resume | It is the only path to state, for both workers and humans | Kill the socket mid-run, reconnect at last seq → zero gaps, zero dupes |
| C3 | **Worker protocol** | Enroll, capabilities, lease, heartbeat, fence, reconcile | The hardest distributed-systems surface, and the plan's one non-negotiable rule | Agent finishes with the browser closed; worker restart neither orphans nor duplicates a run |
| C4 | **Harness adapter contract** | Normalized detect/start/send/interrupt/stream/usage + one real adapter | Every future harness is either cheap or a refactor, decided here | A second adapter ships without touching C1/C2 |
| C5 | **Workstream state machine + attention projection** | Workstream lifecycle, AttentionItem derivation | The sidebar is the product; it must be a pure function of events | Every sidebar group provably derives from the stream; no item appears twice |
| C6 | **Workbench shell** | Sidebar groups, project tabs, Monitor/Focus, ⌘K, layout persistence | It is the integration surface everything else plugs into | Reconnect mid-view preserves layout, selection and live state |
| C7 | **Workspace isolation & evidence** | Worktree per run, diffs, test reports, artifact retention | Without it, "reviewable output" and parallel execution both fail | Two parallel runs on one repo cannot collide |

Two more are *thin but present from day one* — not because they are hard, but because
retrofitting their shape is:

| # | Component | Day-one minimum | Why it can't wait |
|---|---|---|---|
| C8 | **Identity & approval gate** | Single-user session; Approval as a record with scope/resolver/decision, enforced in the command path | Approval bolted onto the UI later is security theater; it must be a gate at the API |
| C9 | **Routing decision slot** | A deterministic stub that returns a `RoutingDecision` with reasons + overrides | Jev itself is deferrable; the *record* it will fill is not. Add the slot, fill it later |

---

## Component detail

### C1 — Domain & event model

The three-level split from §2.2 is the single most consequential schema decision:

- **Task** — the desired outcome. Stable identity, survives retries.
- **Run** — one execution attempt. Immutable start, terminal states, superseded-by.
- **Session** — harness-native conversation state. *May not exist* if the harness has no resume.

Collapsing these three is the classic mistake: it makes retries indistinguishable from
continuations, and it makes "run again from scratch" impossible to express.

Also fixed here: `Workstream` as the user-visible container (primary/child agents, optional
PR, branches, plan, review state); `Event` as `(stream_id, seq, type, payload, actor)` with
a unique constraint on `(stream_id, seq)`; and projections for status and attention,
rebuilt from events rather than mutated in place.

**Done when:** a replay test reconstructs the exact same workstream state and attention
list purely from the event log.

### C2 — Control plane API + durable stream

Fastify + Postgres. Mutations are *commands* (`create_task`, `send_message`, `cancel`,
`resolve_attention`), never ad-hoc updates. Every command takes an idempotency key and
emits events. Clients subscribe per stream with a cursor.

The doc's §8.1 endpoint list is roughly right but underspecified in two places that
matter: **what the retry contract is** (same key → same task, different key → new task)
and **what a cursor is** (a `(stream_id, seq)` pair, not a timestamp or an offset).

**Done when:** reconnect from a stale cursor yields no gaps and no duplicates; a
duplicated POST yields one task.

### C3 — Worker protocol

This is the component I would prototype first and hardest. The blueprint lists the
responsibilities (§4.2) but omits the mechanism that makes "never duplicate a still-running
job" actually true:

1. **Enrollment** — one-time token exchanges for a long-lived worker credential.
2. **Capability advertisement** — OS, arch, CPU, RAM, GPU, installed harnesses, toolchains.
3. **Outbound-only connection** — workers dial out; no inbound shells, ever.
4. **Lease + heartbeat** — a job is leased with a TTL, renewed by heartbeat.
5. **Fencing token** — every lease carries a monotonically increasing epoch; the control
   plane rejects writes from a stale epoch. *This is the missing piece in the doc.*
   Heartbeats alone cannot prevent a resurrected worker from writing.
6. **Command dedupe** — commands are keyed; redelivery is harmless.
7. **Reconciliation** — on reconnect the worker reports what it is actually running; the
   control plane reconciles both directions and marks divergence as `unknown`, never guesses.

**Done when:** three tests pass — (a) agent completes with the browser closed; (b) worker
killed for five minutes and restarted produces no duplicate run and surfaces a visible
`stalled`/`unknown` state; (c) two workers cannot both hold the same lease.

### C4 — Harness adapter contract

Normalized surface: `detect`, `capabilities`, `start`, `resume?`, `send`, `interrupt`,
`stop`, `events`, `observedUsage`, `usageAvailability`. Raw harness payloads are preserved
next to normalized events so debugging never requires re-running.

One decision worth making explicit now: **when a harness cannot resume**, the platform
starts a *new run* with a structured handoff (§4.4) and says so. It does not pretend to
continue. That behavior is part of the contract, not an adapter detail.

First adapter: OpenCode + DeepSeek direct (§4.3), because it is the least exotic and gives
the fastest true end-to-end loop.

**Done when:** a conformance suite runs against recorded fixtures, and adapter #2 lands
without editing C1 or C2.

### C5 — Workstream state machine + attention projection

`AttentionItem` is *derived*, not created by whoever notices something. Derivation rules
come from events plus approval records, with a dedupe key of `(workstream, reason)` so the
same blocker cannot appear in two lists (§7.3's explicit requirement).

Each item carries a proposed action (`approve`, `answer`, `inspect`, `retry`, `merge`) and
a target — that is what separates an attention list from a notification feed. Dismissal
never hides critical errors; only resolution removes an item, and resolution is an event.

**Done when:** each sidebar group is computed by one function over the event stream, and
that function is unit-tested with duplicate-producing event sequences.

### C6 — Workbench shell

From the proposed sidebar: `Needs Action` (expanded, actionable, sorted by urgency) →
`Running` (green state dot, `title` / `model · project`) → `Review & Merge` → `Queued /
Scheduled` → `Recent`, with a compact footer (`N runtimes connected`). Note the mock's row
grammar already encodes two decisions worth keeping: **status is a dot plus a label, never
color alone**, and **model and project are secondary metadata on the row** — so project
context is visible without switching tabs.

Branches adopted from Conductor appear in `Backlog` when nothing has been created
in the branch yet, and in `Running` when Conductor reports work but no
Autopilot run is live. Their source status (backlog, in progress, in review,
done, canceled) is part of the import event, not a single `Imported` placeholder.

The frame is fixed early because every other component renders *into* it. It should be
built against the live event stream from the first commit, even with one fake workstream —
a shell built on mocked arrays will be rebuilt.

**Done when:** reconnect mid-view leaves layout, selection, and live state intact, and the
whole surface is keyboard-traversable.

### C7 — Workspace isolation & evidence

Worktree per run, deterministic branch naming, diff capture, test-report capture, artifact
storage with an explicit retention policy. This is where the doc's "Isolation" success
measure is actually earned.

**Done when:** two parallel runs against the same repo produce two independent diffs and
neither corrupts the other's checkout.

**Workspace transports (built).** The control plane's bare mirror stays the single source
of truth. A runtime that shares `DATA_DIR` (proved by the install-id probe) works in the
control plane's worktree by path (`shared`). Any other runtime that advertises `git` works
in its own clone: it fetches the repository from its forge (the credential sealed to the
runtime's key), only the workstream's own commits from `/api/git/<repoId>.git` with a
lease-scoped token, and pushes only to `refs/autopilot/runs/<runId>`. Merging or
archiving a workstream removes its checkouts on the control plane and on every git
runtime (`workspaces.release`), keeping only each checkout's HEAD under
`refs/autopilot/released/<id>`. The control plane still owns the branch: on
`complete` it checks the pushed ref against the reported `headSha` and fast-forwards the
workstream branch itself, inside its own worktree, before the completion lifecycle. The
token dies with the lease, so fencing covers git writes too: a stale or expired lease can
neither push nor complete. See `docs/architecture/04-chat-module.md` (worker protocol) and
`docs/deployment.md` (modes and security).

---

## Dependency order

```
                    ┌──────────────────────────┐
                    │ C1 domain + event model  │
                    └────────────┬─────────────┘
              ┌──────────────────┴──────────────────┐
     ┌────────▼─────────┐                  ┌────────▼─────────┐
     │ C2 API + stream  │                  │ C5 attention     │
     └───┬──────────┬───┘                  │    projection    │
         │          │                      └────────┬─────────┘
  ┌──────▼───────┐  │                               │
  │ C3 worker    │  │                               │
  │    protocol  │  │                               │
  └──────┬───────┘  │                               │
  ┌──────▼───────┐  │                               │
  │ C4 adapter   │  │                               │
  └──────┬───────┘  │                               │
         │          │                               │
  ┌──────▼───────┐  │                               │
  │ C7 worktree  │  │                               │
  │    + evidence│  │                               │
  └──────────────┘  └───────────────┬───────────────┘
                                    │
                           ┌────────▼─────────┐
                           │ C6 workbench     │
                           │    shell         │
                           └──────────────────┘

  C8 approval gate  ─╌╌╌╌  cuts across C1→C6 (gate in the command path)
  C9 routing slot   ─╌╌╌╌  cuts across C1 (record shape) and C6 (override UI)
```

C3 and C6 can be built concurrently against the C1/C2 contract — the shell does not need a
real worker to render a real stream, and the worker does not need a real UI to be tested.

---

## Milestones

| Milestone | Builds | Proves |
|---|---|---|
| **M1 — Spine** | C1, C2, C5-lite, C6 against a fake worker | The contract is right and the shell is live, not mocked |
| **M2 — Disconnect-proof** | C3, C4, C7 | The acceptance test: close the browser, come back, everything is still true |
| **M3 — Reviewable** | C8 + evidence in the detail pane | Diff, tests and approvals are trustworthy and gated at the API |
| **M4 — Attention-first** | C5 complete, Monitor/Focus, ⌘K | Triage works without opening a task |
| **M5 — Routing** | C9 filled by Jev + policy | Model/harness/account choice is recorded, explainable, overridable |

The one automated test that should exist before M3 and never break afterwards:

> **The disconnect test.** Create a task → worker leases it → harness runs → kill the
> client → kill the worker → restart → reconnect. Assert: one run, no duplicates, ordered
> history, correct sidebar group, and a visible stalled-then-recovered transition.

---

## Deliberately deferred

Not "later because it's hard" — later because it is *surface over a spine that doesn't
exist yet*, and shipping it early creates the illusion of progress.

| Deferred | Why it waits | Revisit when |
|---|---|---|
| Jev classifier | A deterministic stub fills the same slot with the same record | C9 slot exists and there is a task set to calibrate against |
| MCP + external clients | Delegation is worthless before leases and events are trustworthy | M2 passes |
| Project cockpit (tabs, roadmap, tickets, PR sync) | Multiplies surface area by every component above it | M4 is stable |
| Previews / proxy / screenshots | High security surface, zero core signal | M3 has real artifacts to preview |
| Usage history & forecasting | Live per-instance allowances now ship; trends still need a time-series store | After M5 |
| Mobile / PWA | Responsive shell, not a second architecture | After M4 |
| Swarm / Portainer / ARM64 images | Real cost, but parallel to product risk — run it as a second track | In parallel with M1 |
| Herdr, model gateway, cloud workers | Explicitly optional in the source plan | Post-M5 |

---

## Gaps in the blueprint to decide now

These are places where the plan describes an outcome but not a mechanism. Cheap to
settle now, expensive to discover at M2.

1. **Lease fencing.** Heartbeats alone cannot stop a zombie worker from writing. Needs an
   epoch/fencing token — a real gap in §4.2.
2. **Attention derivation.** §7.3 states the dedupe *requirement* but not the rule set that
   produces items. This is C5's whole job and should be written before C6 hardens.
3. **Event retention.** An append-only log with tool streams will grow fast. Decide
   compaction and retention at C1, not after the Pi's SSD fills.
4. **Resume semantics per harness.** "Resume (if supported)" needs a defined fallback
   (new run + handoff) or the Run model will be wrong.
5. **Per-workstream concurrency.** Nothing says whether two runs on one workstream may
   write the same branch. C7's worktree policy depends on the answer.
6. **Local dev loop.** The plan jumps to Swarm. We need Compose + seeded DB + a fake worker
   to iterate, or M1 is gated on cluster readiness.
7. **Acceptance tests as code.** §7.13's six user scenarios should become the M2/M4 test
   suite, not a manual checklist.

---

## Decisions needed before scaffolding

1. **Dev-first or Swarm-first?** Recommended: Compose on a laptop for M1–M2, deploy the
   same images to the Pi during M3. The Pi becomes a deployment target, not a prerequisite.
2. **First harness confirmed?** The plan says OpenCode + DeepSeek direct. Is OpenCode
   installed and authenticated on a machine you can point at a test repo?
3. **Auth from day one?** Recommended: single-user session now, but the approval *record*
   and the gate in the command path from the first migration — so RBAC later is a widening,
   not a rework.
