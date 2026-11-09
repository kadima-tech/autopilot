# Design review flow v1 (archived)

> **Archived.** v1 exposed design as a project-level review record. Design is now
> feature-scoped: a feature ticket's `Needs design` flag creates a real design
> ticket on the same board, and the review is owned by that ticket. The v1
> records are backfilled into design tickets at boot and the old read routes
> still resolve them. See [`docs/design-tickets.md`](../design-tickets.md) for
> the current model. The self-review artifacts in
> [`design-self-review/`](./design-self-review/) are kept as the historical
> proof of the v1 loop.

A design review is a project-level, versioned control-plane record. It can be
started from the project **Design** tab or from any planning ticket; both
entries resolve to the same record. It is not a board column and it never
changes a ticket's status.

## Capability probe (self-hosted, this machine)

Run with `pnpm harnesses --json`:

| Harness | Status | Adapter | Design modes |
| --- | --- | --- | --- |
| OpenCode | ready | `opencode` | annotated low-fi spec, interactive HTML prototype |
| Claude Code | ready | `claude` | annotated low-fi spec, interactive HTML prototype |
| Codex CLI | ready | `codex` | annotated low-fi spec, interactive HTML prototype |
| Antigravity | ready | `antigravity` | annotated low-fi spec, interactive HTML prototype |
| Grok Build | ready | `grok` | annotated low-fi spec, interactive HTML prototype |
| DeepSeek Harness | ready | `dsh` | annotated low-fi spec, interactive HTML prototype |
| OpenShell | missing | — | not needed by this flow |

No configured adapter declares image generation. **Generated image** is
therefore offered as visibly unavailable with the reason "No configured harness
can generate images…" and never as a placeholder artifact. HTML prototypes are
produced as self-contained HTML and previewed in a sandboxed frame.

The API probes online runtime capabilities plus the project's harness policy on
every capability read and again before each stage run. Only ready, assigned,
mode-capable harnesses are offered. A per-stage override is accepted only from
that qualified set. If none qualify, a new review is rejected before any row is
created; a stage run is stopped with `status = blocked` before a version is
inserted.

## Stages, gates, versions

Fixed stages: **Brief → Critique → Directions → Spec → Handoff**, each emitting
its fixed artifact shape.

Exactly three human gates:

- **G1** approves one Brief version.
- **G2** chooses exactly one direction id from one Directions version.
- **G3** approves and pins one Spec version.

Re-running a stage inserts the next version. Artifact content is never updated;
approval only marks the row. G3 writes `pinned_spec_version_id` on the review,
and Handoff always reads that pinned version. A later Spec draft does not move
the pin (covered by `apps/api/src/domain/design-review.test.ts`).

Handoff creates exactly one `project_tasks` row in `backlog` and records it on
the review. It does not create a workstream or a run, and no design action calls
`task.create`.

## Skill packs

Reference packs are declared in `packages/contracts/src/design-review.ts`:

- **Google Elephant-Goldfish Model** — Brief + adversarial Critique.
- **Design Shotgun** — multi-variant Directions + comparison/feedback Critique.
- **Image explorations** — a reference pack that requires generated images and
  is consequently shown unavailable in this environment. It exists so an
  unrunnable pack is visible rather than hidden.

A pack declares its stages, modes and harness needs. Stages it does not declare
fall back to the built-in prompts. An unregistered pack id is rejected at start
and shown as `Unregistered pack (…)` if an old record references it; it is never
silently replaced by built-in prompts.

## Self-hosted run

`pnpm design:self-review` executes the same commands against an in-memory
control plane and writes the fixed artifacts to
[`docs/archive/design-self-review/`](./design-self-review/):

- `brief.md`, `critique.md`, `directions.md`, `spec.md`, `handoff.md`
- `run.json` — harness choice/reason per version, gate decisions, pinned spec,
  the one implementation ticket, capability probe, and proof that zero
  workstreams/runs were created.

The first run used the **Design Shotgun** pack, chose **Same-surface review
tab**, approved G3 on spec version 1, and handed off one implementation ticket.

## Follow-up tickets suggested by the self-review

1. **Execute stage prompts through the selected harness.** v1 records the
   qualified harness, its reason and the exact prompt, but the artifact compiler
   is built-in and deterministic. Wiring the prompt through the runtime adapter
   is the next capability, not something v1 claims already happened.
2. **Post-G3 draft policy.** The API allows a Spec rerun after G3 as an explicit
   draft that cannot move the pin. Decide whether the UI should keep exposing
   that action or show Spec as read-only after approval.
3. **Image generation capability.** When an image-capable harness exists, add a
   runtime-declared capability and a first-class image artifact; keep the
   unavailable state until then.
4. **Review lifecycle.** Add cancel/archive and a way to deliberately supersede
   an approved review without editing its artifacts.
5. **Prototype preview hardening.** Validate HTML prototype CSP, height and
   asset behaviour across the desktop shell before treating it as a polished
   preview.
6. **Project Design surface density.** The review row is intentionally compact;
   add filters (status, pending gate, pack) once a project has many reviews.
