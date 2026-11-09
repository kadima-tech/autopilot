# Handoff — Design review flow v1 — Design entry view

_Annotated low-fi spec · pack: Design Shotgun · version 1_

## Approved input

- Pinned spec: **version 1** (`dver_6a6e418a57`)
- Chosen direction: **Same-surface review tab**
- Spec mode: Annotated low-fi spec
- Stage harness: claude

## Implementation scope

Build the approved, pinned design. The implementation ticket is a planning item; this flow never starts a worker or writes code.

## Acceptance criteria

- The project Design tab lists versioned reviews attached to the project.
- Any planning ticket has a Start design review action that resolves to the same review record.
- Stage order and the three gates are enforced by the API, not only the UI.
- Re-running a stage creates a new version; an approved version is immutable.
- G3 pins one spec version; Handoff uses that exact version and creates exactly one planning ticket.
- Unsupported output modes and packs are visibly unavailable with a reason.
- No worker is started by the design flow.

## Out of scope / follow-ups

- No automatic implementation or worker start from this review.
- No multi-reviewer approvals, comments or share links.
- No Figma import/export or arbitrary third-party skill installation.
- Any change to the pinned spec requires a new review; a draft after G3 must not replace this handoff.

## Implementation ticket

Created exactly one ticket: **Implement design: Design review flow v1 — Design entry view** (`ptask_798e1580c9`).
