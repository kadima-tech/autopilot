# Critique — Design review flow v1 — Design entry view

_Annotated low-fi spec · pack: Design Shotgun · version 1_

## Adversarial read

The brief is treated as incomplete on purpose. The critique is about the idea, not the author.

## Findings

### Blocker — the entry point can be read as a second app

A project Design tab plus a ticket action is only one surface if both resolve to the same versioned review record. If the ticket action opens a separate workspace, the flow has already forked. The implementation must prove the ticket entry selects an existing project review or creates one in place.

### Blocker — a later draft could silently become implementation input

Spec versions are drafts until G3. The review must store the pinned spec version on the review itself, not merely the latest spec row. Handoff and the implementation ticket must reference that pinned id, and re-running Spec after G3 must not move the pin.

### Blocker — unsupported output modes must not degrade

Generated image output is only real if a configured harness can produce it. When no harness qualifies, the review must stop before a version is inserted and show the reason. A placeholder image is worse than an unavailable mode.

### Follow-up — pack coverage is partial by design

**Design Shotgun** declares Directions and Critique. The remaining stages use the built-in prompts. The UI must say this rather than implying the pack owns the whole flow.

### Follow-up — the gate is a decision, not a checkbox

G1, G2 and G3 are separate decisions. A rejected gate must leave the stage open, and only an approved gate may advance. The gate history is part of the record.

### Answered by the brief

Single decision maker, no comment threads, no share links, no automatic implementation and no worker start are explicit v1 boundaries. The critique does not reopen them.

## Risks named in the brief

- One decision maker per review.
- Fixed stages: Brief, Critique, Directions, Spec, Handoff; fixed artifacts.
- Exactly three gates: G1 brief approved, G2 direction chosen, G3 spec approved.
- Harness choice is per stage, with an override among qualified harnesses only.
- Image output is unavailable unless a configured harness can generate images.

## Questions that must be answered before directions

- How much of the artifact UI belongs in the project Design tab versus the ticket overlay?
- Should a post-G3 spec draft be runnable at all, or only visible in history?
- Which empty/error states must the first implementation cover?

## Stage prompt (recorded for provenance)

_Selected pack prompt:_

  You are running the Critique stage with the Design Shotgun reference pack.

  Compare the proposed directions against the brief instead of reviewing each in isolation.

  1. Which direction survives the constraints, and which constraints are actually load-bearing?
  2. Where do the directions accidentally share the same failure?
  3. What feedback would change the recommendation?
  4. Which direction is cheapest to prototype, and which is cheapest to maintain?
  5. Name one thing to remove from the recommended direction before Spec.

  Mark each finding blocker / follow-up / answered-by-brief.
