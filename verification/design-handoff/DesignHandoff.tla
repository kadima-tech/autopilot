--------------------------- MODULE DesignHandoff ---------------------------
(***************************************************************************)
(* Design to engineering: a design review is approved and its pinned spec *)
(* handed to the implementation ticket.                                    *)
(*                                                                         *)
(*   A1, A2  two approvals of the review's spec: G3 (design_stage.rs       *)
(*           decide_design_gate), the canvas (approve_design_proposal) or  *)
(*           the Handoff stage (run_design_stage). Each checks the review  *)
(*           is not handed off and no design turn is active, then          *)
(*           pin_approved_spec records the handoff version, sets the       *)
(*           review `handed_off`, marks the design ticket done and records *)
(*           `design.approved`, which starts engineering.                  *)
(*   S       a person runs a design stage: the same checks, then enqueue   *)
(*           queues a turn and sets the review and the ticket in progress. *)
(*   T       the queued turn ends: its artifact becomes a version, or it   *)
(*           fails and design_agent.rs fail blocks the review.             *)
(*   Cancel  the user cancels the design ticket.                           *)
(***************************************************************************)
EXTENDS Naturals

CONSTANTS
    FixLockReview,     \* the checks and the write run in one transaction, the review row locked
    FixCancelled       \* a handoff refuses a cancelled design ticket

Approvers == {"A1", "A2"}
Procs == Approvers \cup {"S"}

VARIABLES
    review,          \* design_reviews.status
    ticket,          \* the design ticket's project_tasks.status
    turn,            \* the design turn: none, active or ended
    approvals,       \* design.approved signals recorded
    handedOff,       \* the review has been handed off at some point
    cancelled,       \* the user cancelled the design ticket
    lock,            \* who holds the review row
    pc

vars == <<review, ticket, turn, approvals, handedOff, cancelled, lock, pc>>

Init ==
    /\ review = "approved"
    /\ ticket = "in_review"
    /\ turn = "none"
    /\ approvals = 0
    /\ handedOff = FALSE
    /\ cancelled = FALSE
    /\ lock = "none"
    /\ pc = [p \in Procs |-> "check"]

Goto(p, step) == pc' = [pc EXCEPT ![p] = step]
Free(p) == ~FixLockReview \/ lock \in {"none", p}
Take(p) == lock' = IF FixLockReview THEN p ELSE "none"
Open == review # "handed_off" /\ turn # "active"

Check(p) ==
    /\ pc[p] = "check" /\ Free(p)
    /\ IF Open
          THEN /\ Take(p) /\ Goto(p, "write")
          ELSE /\ lock' = "none" /\ Goto(p, "done")
    /\ UNCHANGED <<review, ticket, turn, approvals, handedOff, cancelled>>

\* pin_approved_spec; fixed, it leaves a cancelled ticket alone and refuses. A second handoff
\* version collides with the first on unique (review_id, stage, version) and rolls back.
Pin(p) ==
    /\ p \in Approvers /\ pc[p] = "write"
    /\ IF handedOff \/ (FixCancelled /\ ticket = "cancelled")
          THEN UNCHANGED <<review, ticket, approvals, handedOff>>
          ELSE /\ review' = "handed_off"
               /\ handedOff' = TRUE
               /\ ticket' = "done"
               /\ approvals' = approvals + 1
    /\ lock' = "none"
    /\ Goto(p, "done")
    /\ UNCHANGED <<turn, cancelled>>

Enqueue ==
    /\ pc["S"] = "write"
    /\ turn' = "active"
    /\ Goto("S", "status")
    /\ UNCHANGED <<review, ticket, approvals, handedOff, cancelled, lock>>

\* enqueue's caller sets the review and the ticket in progress; fixed, inside the locked transaction.
Status ==
    /\ pc["S"] = "status"
    /\ review' = "in_progress"
    /\ ticket' = IF ticket = "cancelled" THEN ticket ELSE "in_progress"
    /\ lock' = "none"
    /\ Goto("S", "done")
    /\ UNCHANGED <<turn, approvals, handedOff, cancelled>>

TurnFails ==
    /\ turn = "active"
    /\ turn' = "ended"
    /\ review' = "blocked"
    /\ UNCHANGED <<ticket, approvals, handedOff, cancelled, lock, pc>>

\* The artifact is refused when the review is handed off; design_agent.rs then fails the turn.
TurnProduces ==
    /\ turn = "active"
    /\ turn' = "ended"
    /\ review' = IF review = "handed_off" THEN "blocked" ELSE "in_progress"
    /\ UNCHANGED <<ticket, approvals, handedOff, cancelled, lock, pc>>

\* The user cancels an open design ticket.
Cancel ==
    /\ ticket \notin {"cancelled", "done"}
    /\ ticket' = "cancelled"
    /\ cancelled' = TRUE
    /\ UNCHANGED <<review, turn, approvals, handedOff, lock, pc>>

Next ==
    \/ Cancel \/ Enqueue \/ Status \/ TurnFails \/ TurnProduces
    \/ \E p \in Procs : Check(p)
    \/ \E p \in Approvers : Pin(p)

Spec == Init /\ [][Next]_vars

(* --- rules ------------------------------------------------------------- *)

TypeOK ==
    /\ review \in {"approved", "in_progress", "blocked", "handed_off"}
    /\ ticket \in {"in_review", "in_progress", "done", "cancelled"}
    /\ turn \in {"none", "active", "ended"}
    /\ approvals \in 0..2

\* Engineering is started from one design approval.
HandedOffOnce == approvals <= 1

\* A handed-off review stays handed off: its pinned spec is what engineering builds.
HandoffIsFinal == handedOff => review = "handed_off"

\* A handed-off review's design ticket stays done.
HandedOffTicketIsDone == handedOff => ticket = "done"

\* No design turn works on a review after its handoff.
NoTurnAfterHandoff == handedOff => turn # "active"

\* A design ticket the user cancelled is not handed off.
CancelledTicketStaysCancelled == cancelled => ticket = "cancelled"
=============================================================================
