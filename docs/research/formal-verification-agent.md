# Formal verification as an Autopilot agent or plugin

Research for ticket #868. Research and recommendation only; nothing here is built.

**Recommendation: pilot, on Autopilot itself, with TLA+ only.** Details in
[Recommendation](#recommendation). Lean is a second step, Bend 2 is watched, not adopted.

Source key: **[F]** read during this research; **[B]** background knowledge, not re-fetched
this run, so check before relying on a number.

## 1. The three backends

| | TLA+ (TLC, Apalache, TLAPS) | Lean 4 | Bend 2 |
|---|---|---|---|
| What you write | A model of the design (states, actions, properties), not the code | A program or model plus theorems, proved with tactics | A program (`.bend`) plus `LAWS.bend` (properties) and `PROOF.bend` (proofs) |
| Checked by | Exhaustive search of a bounded model (TLC), symbolic (Apalache), or a proof (TLAPS) | Kernel checks a proof term; proofs are unbounded | Compiler: `bend PROOF.bend` fails until every law is proved |
| Best for | Protocols, concurrency, state machines, retries, leases, ordering, liveness | Algorithms, arithmetic, data-structure invariants, parsers, policy and rule engines | New small programs written by agents, where the proof is the commit gate |
| Result for a false property | A shortest counterexample trace | None; you get a stuck proof | A type error; no counterexample |
| Result for a true property | True only inside the bound (small N), unless proved with TLAPS | True for all inputs | True for all inputs, in Bend's semantics |

### TLA+
- Fit: distributed or concurrent designs and workflow state machines. AWS reports using it on
  S3, DynamoDB and others and finding subtle design bugs that testing missed; engineers
  were productive after a few weeks **[B]**, [AWS, CACM 2015](https://cacm.acm.org/research/how-amazon-web-services-uses-formal-methods/).
  Also used at Microsoft and Intel **[F]** via the search summary
  ([TLA+ home](https://lamport.azurewebsites.net/tla/tla.html)).
- Agent fit: counterexample traces are an ideal feedback loop; an agent can fix a model until TLC
  is green and then read a trace back as a bug report. LLMs help with TLAPS proof
  decomposition, but proofs are still research-grade
  ([arXiv 2512.09758](https://arxiv.org/html/2512.09758v2)) **[F]**.
- Effort: a first model of one component is days; the cost is choosing what to abstract. Per
  property afterwards: hours. Needs Java and the TLC jar.
- Maintenance: the model drifts from the code. Nothing ties them together unless someone re-checks
  after changes; this is the main ongoing cost.
- Cannot do: say the code matches the model; check unbounded sizes with TLC; reason about
  performance, floats or UI; cover what the author left out of the model.

### Lean 4
- Fit: logic that must be right for all inputs. AWS verified the Cedar authorization language
  with Lean and differential testing against the Rust implementation **[B]**
  ([Cedar paper](https://www.amazon.science/publications/cedar-a-new-language-for-expressive-fast-safe-and-analyzable-authorization));
  Lean is also AWS's chosen verification infrastructure **[F]** (search summary). Veil embeds
  TLA+-style transition systems in Lean, so one model can be checked, then proved **[F]**.
- Agent fit: a 2026 evaluation names Claude Opus 4.7 and Gemini 3.1 Pro as the best proof
  writers, at roughly $0.075 per attempt on average
  ([arXiv 2606.05632](https://arxiv.org/html/2606.05632v1)) **[F]**. The kernel makes a wrong
  proof impossible to pass, so an agent cannot talk its way through. Failure mode: it runs
  out of budget on a hard lemma.
- Effort: high. Proof effort is commonly several times the size of the code; simple arithmetic
  and state-transition invariants are tractable, anything with I/O, async or large libraries is
  not. Needs elan and a toolchain; Mathlib is large to build.
- Maintenance: proofs break when the model changes; they are brittle but fail loudly.
- Cannot do: prove the real Rust or TypeScript. You prove a Lean *model* of it, so the same
  model-vs-code gap as TLA+ applies unless you extract or test the model against the code.
  Does not find bugs by itself; it only confirms or fails to confirm a claim.

### Bend 2
- What it is: released 17 September 2026 by Higher Order Company; dependent types, laws as
  types, proofs as functions, no tactics or proof search
  ([README](https://github.com/HigherOrderCO/Bend), [review](https://akitaonrails.com/en/2026/09/19/new-ai-language-just-released-bend-2/)) **[F]**.
  Bend 1 and HVM programs do not carry over.
- Fit: only when the program itself is written in Bend: small self-contained logic where an
  agent writes both code and proof, with the human writing the laws. It is the only one of
  the three where proof and code are the same artifact, so there is no drift.
- Limits **[F]** (README): young ("expect bugs"); compiler "99% AI-written and not yet fully
  audited"; only Nat, U32, F32 (F32 is axiomatic, so no float proofs); tiny library, no HTTP,
  JSON, TLS or regex; no test framework or debugger; no Windows; the parser and translation
  are not proven (only the kernel is).
- Effort: low to start, but every Autopilot project would have to be, or contain, Bend code. That
  rules it out for existing TypeScript and Rust projects.
- Cannot do: verify code in any other language; floats; anything needing the missing
  libraries. Laws are written by a human, so a weak law proves nothing useful.

### Shared limit
All three prove what you state, about a model or a program you wrote. The risk that matters
for agents is a **vacuous or wrong property**: an agent that writes both the spec and the
check can make a green result that means nothing. Every design below treats that as the main
threat (see mutation checks in §3).

## 2. Which backend for which project

| Project type | Property worth checking | Backend |
|---|---|---|
| **Autopilot** (control plane, worker, ticket flow) | Lease and claim never gives one run to two workers; a workstream never skips or repeats a state; retries and the platform commit/push step stay idempotent; no ticket is stuck in a state with no exit | TLA+ first; Lean for pure rules (state-transition tables, priority ordering) |
| **Payments or billing service** (web backend) | Balances are conserved across transfers and retries; an idempotency key applies a charge at most once; rounding never creates money | TLA+ for the retry and idempotency protocol; Lean for the arithmetic and ledger invariant |
| **Mobile app with offline sync** | Replicas converge after any order of sync, merge and conflict; no write is lost after a reconnect | TLA+ (convergence, liveness); Lean only for a merge function |
| **Library or CLI with a rule engine** (permissions, pricing, parser, scheduler) | The function is total, sorted, bounded, or permission-monotone for all inputs | Lean (or Kani for bounded Rust **[F]**); Bend 2 only if it is greenfield and tiny |
| **Embedded or firmware** | No overflow, bounded state | Out of scope here; closer to Kani or similar tools **[F]** |
| **UI-heavy or ML products** | Almost nothing | None; not worth it |

Rule of thumb for the agent: verify where a bug is **expensive and invisible to tests**
(concurrency, ordering, money, permissions) and the logic can be stated in a page. Do not verify
glue code, UI, or anything whose spec is "looks right".

## 3. Shape of the agent or plugin

Autopilot already has the host for this. The technical debt plugin
(`plugins/tech-debt/DESIGN.md`) is the template: workflow-graph nodes that are opt-in per project,
subscribe to events such as `pr.merged`, run one agent turn, write a JSON result, show it as a
stage on the workstream, and never block a ticket or merge. The Project Lead asks the user before
acting. Formal verification should use the same shape, as a plugin `autopilot.formal-verification`.

**When it is invoked**
1. *Propose* (project lead, or a `scan` tool): reads the repository, ranks candidates by
   concurrency, money, permissions and past bug fixes, and asks the user which to verify. It
   does not pick silently.
2. *Create* (a ticket of kind "verify X"): the agent builds the first model and properties.
3. *Re-check* (node on `pr.merged`, and optionally on pull request): when files a model covers
   changed, re-run the checks and report drift. A model records the files and commit it was
   written against.

**Input:** a target (component and paths), the properties in plain language, the backend choice
(default by the table above), and bounds. The user confirms the properties; that is the one
human step because it is where a vacuous result starts.

**What it produces** (in the repository, so it reviews like code): `verification/<target>/`
with the model (`.tla` plus `.cfg`, or `.lean`), a short `README` of assumptions and
omissions, a rerun command, and a `verification.json` result (status, properties, bounds,
counterexample, covered files, commit).

**Making the result trustworthy** (from [agent-formal-verify](https://github.com/michael-denyer/agent-formal-verify) **[F]**):
- mutation checks: break the model or reintroduce a past bug and require the check to fail;
- map each counterexample to a source line and check it is reachable in shipped settings;
- the report must list assumptions, bounds, omitted constraints and unfinished proofs;
- independent review of properties against the code by a second agent.

**How results reach the user and tickets**
- A *Formal verification* stage on the workstream next to Technical debt, from `verification.json`.
- A counterexample becomes a ticket (bug) with the trace, a proposed fix, and a link to the model;
  the Project Lead asks before filing it.
- Drift or a failed re-check is a non-blocking check on the pull request, the same policy as debt
  nodes. Blocking is a later, explicit project setting once the checks are stable.
- Tool setup (Java and TLC, elan and Lean) is installed into the toolchain directory the worker
  already provides, never globally.

**Cost to Autopilot of building it:** a native plugin on the existing node/stage machinery
(small to medium); the prompts and the tool installer are most of the work. No new core concepts.

## 4. pstack as a starting point

pstack is Lauren Tan's (poteto) engineering skill library, MIT, upstream at
`cursor/plugins/tree/main/pstack`, with ports for Claude Code, Codex and others, 44 public
skills and 24 principle references **[F]**
([reference](https://github.com/michael-denyer/pstack-claude/blob/main/docs/reference.md),
[PickleBoxer/pstack](https://github.com/PickleBoxer/pstack)).

Relevant skills **[F]**:
- `/create-formal-verification-skill`: generates a project-local skill that formally verifies one
  high-risk property. `/maintain-formal-verification-skill` re-syncs it when the code moves.
- `/statechart`: checks a TLA+ model and draws a Mermaid statechart with the shortest path to each
  state that breaks a rule.
- Supporting: `/create-verification-skill`, `/blast-radius`, `/interrogate`, `/tdd`.

Assessment:
- **Good:** it covers the proven loop (pick one high-risk property, model it, check it, keep it in
  sync) and is TLA+-centred, which matches the recommended first backend. It is project-local, so
  each project owns its model. Skills are plain markdown, so it is cheap to read and reuse.
- **Gaps:** it is a prompt and skill set, not a runtime. It has no event triggers, no
  structured result, no ticket linkage, no toolchain installer, no Lean or Bend path, and no
  enforced mutation or vacuity checks (I read only the skill descriptions, not their bodies, so
  confirm this in the pilot). It depends on a human invoking it.
- **Use:** treat it as prompt source and design reference for the create, maintain and statechart
  steps, not as a dependency. Check the licence and attribution when copying. The closest
  existing prior art for tooling is `agent-formal-verify` (TLA+, Lean 4, Kani; setup skill;
  mutation checks) but it is **GPL-3.0** **[F]**, so reuse its ideas, not its text or code,
  in an open-source Apache or MIT project unless the licence fit is confirmed.

## 5. Recommendation

**Pilot, on Autopilot, TLA+ only. Do not build the general plugin yet.**

Why: the value is real where concurrency and protocols exist, and Autopilot has several (leases,
claims, workstream states, retry, commit-and-push). The plugin host already has the shape. The
unknown is not "can an agent write a TLA+ model" (it can) but "does the result stay true and
useful as code changes". A pilot answers that for the cost of one ticket.

**Suggested pilot scope (separate ticket):**
1. One property family: *work leasing*: a run is held by at most one worker, expired leases are
   reclaimed, nothing is lost or run twice. Start from `apps/worker/src/lease.rs` (about 1000
   lines) and the server's claim logic.
2. One TLA+ model with TLC, in `verification/leases/`, with assumptions and a rerun command.
3. Mutation check: reintroduce at least two past lease bugs from git history and show TLC finds
   them. If it does not, the model is vacuous.
4. A manual agent run using the pstack create and maintain skills as prompt source; no plugin code.
5. Success: finds or rules out at least one real design bug, or catches all mutations; the
   model stays in sync across at least a few merged pull requests with under about an hour of
   upkeep each. Failure on either is the reason to stop.
6. Only then ticket the plugin (nodes, stage, ticket flow, toolchain installer), then Lean for
   pure rules, and check one external project type (e.g. a ledger service).

**Defer:** Bend 2. It only helps greenfield Bend code, is a month old and unaudited, and no existing
Autopilot project uses it. Revisit when it has a stable release and a TypeScript or Rust story.
**Drop:** nothing; the cost of the pilot is low and bounded.

Open questions for the pilot: who owns the model when it drifts; whether the licence of reused prompts
is acceptable; how much of the toolchain (Java for TLC) projects will accept.
