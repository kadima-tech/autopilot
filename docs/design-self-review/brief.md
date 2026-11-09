# Design brief — Design review flow v1 — Design entry view

_Annotated low-fi spec · pack: Design Shotgun · version 1_

## Problem

Autopilot has project planning and engineering surfaces, but no design review surface. A design decision is either discussed outside the product or turned directly into implementation. There is no fixed artifact for a brief, no adversarial critique, no explicit direction choice, and no pinned spec that an implementation ticket can point at.

## What this review must decide

The design for **Design review flow v1 — Design entry view** must settle the user-facing shape and behaviour before implementation starts. This brief is the G1 artifact: approved here, it becomes immutable.

## Success criteria

- No multi-reviewer approvals, comments or share links.
- No Figma import/export, design-system rewrite or arbitrary third-party skill installation.
- No auto-implementation and no worker start.
- No second design application.

## Non-goals for v1

- No multi-reviewer approvals, comments or share links.
- No Figma import/export, design-system rewrite or arbitrary third-party skill installation.
- No auto-implementation and no worker start.
- No second design application.

## Constraints

- One decision maker per review.
- Fixed stages: Brief, Critique, Directions, Spec, Handoff; fixed artifacts.
- Exactly three gates: G1 brief approved, G2 direction chosen, G3 spec approved.
- Harness choice is per stage, with an override among qualified harnesses only.
- Image output is unavailable unless a configured harness can generate images.

## Evidence / signals to check

- API tests exercise gates, pinning, capability offering and unavailable packs.
- The review can complete its own Design entry run end to end.
- A handoff ticket exists without a workstream or run row.

## Open questions

- How much of the artifact UI belongs in the project Design tab versus the ticket overlay?
- Should a post-G3 spec draft be runnable at all, or only visible in history?
- Which empty/error states must the first implementation cover?

## G1 checklist

- [ ] The problem is stated in user-visible terms.
- [ ] v1 non-goals are explicit.
- [ ] Success criteria are checkable, not aspirational.
- [ ] The brief keeps the single-decision-maker constraint.
- [ ] Approving this version will lock it.

## Working brief (author input)

# Design entry view

## Problem
Autopilot has project planning and engineering surfaces, but no design review surface. A design decision is either discussed outside the product or turned directly into implementation. There is no fixed artifact for a brief, no adversarial critique, no explicit direction choice, and no pinned spec that an implementation ticket can point at.

## What the review must decide
Design one project-level Design surface, plus an entry from any planning ticket, that runs Brief → Critique → Directions → Spec → Handoff with exactly three human gates. The first real run of the flow should review this Design entry view itself.

## Users
- A project owner deciding what to build before spawning an engineer.
- A reviewer opening a ticket and asking for design work.
- An implementer who needs the approved spec, not a later draft.

## Current behaviour
- Planning tasks carry objectives and workstreams, but no design record.
- Design conversations happen in chat or a separate tool.
- Nothing marks a spec as approved or pinned.
- Output modes are not gated by what the machine can actually produce.

## Success criteria
- The project Design tab lists versioned reviews attached to the project.
- Any planning ticket has a Start design review action that resolves to the same review record.
- Stage order and the three gates are enforced by the API, not only the UI.
- Re-running a stage creates a new version; an approved version is immutable.
- G3 pins one spec version; Handoff uses that exact version and creates exactly one planning ticket.
- Unsupported output modes and packs are visibly unavailable with a reason.
- No worker is started by the design flow.

## Non-goals for v1
- No multi-reviewer approvals, comments or share links.
- No Figma import/export, design-system rewrite or arbitrary third-party skill installation.
- No auto-implementation and no worker start.
- No second design application.

## Constraints
- One decision maker per review.
- Fixed stages: Brief, Critique, Directions, Spec, Handoff; fixed artifacts.
- Exactly three gates: G1 brief approved, G2 direction chosen, G3 spec approved.
- Harness choice is per stage, with an override among qualified harnesses only.
- Image output is unavailable unless a configured harness can generate images.

## Evidence / signals
- API tests exercise gates, pinning, capability offering and unavailable packs.
- The review can complete its own Design entry run end to end.
- A handoff ticket exists without a workstream or run row.

## Open questions
- How much of the artifact UI belongs in the project Design tab versus the ticket overlay?
- Should a post-G3 spec draft be runnable at all, or only visible in history?
- Which empty/error states must the first implementation cover?

