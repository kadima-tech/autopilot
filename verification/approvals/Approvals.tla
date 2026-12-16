---------------------------- MODULE Approvals ----------------------------
(***************************************************************************)
(* Engineering approvals: how a person's answer to an approval card is     *)
(* taken (apps/server/src/domain/approval_resolution.rs `resolve`).        *)
(*                                                                         *)
(* Two approvals, one of each kind that owns something:                    *)
(*   E  an `execute` approval that parks run R in `pending_approval`       *)
(*      (tasks.rs request_execution_approval). Approving it queues R;      *)
(*      denying it cancels R.                                              *)
(*   T  a `tool` approval that running run S asked for. The agent's hook   *)
(*      polls T's row and runs the tool once it reads `approved`           *)
(*      (apps/worker/kit tools.rs).                                        *)
(*                                                                         *)
(* Each answer is a process. Two people answer E (approve, deny); for T a  *)
(* person approves, a person denies, and switching auto-approve on         *)
(* releases it (release_pending_tool_approvals: resolve(approved)). The    *)
(* user can cancel R (commands.rs cancel_run) and S can end at any time.   *)
(*                                                                         *)
(* In the code before the fix a resolve is three steps with nothing        *)
(* holding them together: read the row and the run (the guards), write the *)
(* decision with an unconditional `update approvals set status = $2 where  *)
(* id = $1`, then append `approval.resolved` and `run.queued` or           *)
(* `run.cancelled` in their own transaction. The run's status is a fold of *)
(* its events, and `run.queued` sets `queued` whatever came before         *)
(* (projector.rs touch_run).                                               *)
(***************************************************************************)
EXTENDS Naturals

CONSTANTS
    FixExecuteAtomic,  \* E: guards, claim and events in one transaction under the workstream lock
    FixToolClaim,      \* T: the decision is written only while the row is still pending
    FixMergeGate       \* auto-merge waits only on approvals someone can still answer

ExecuteResolvers == {"approveE", "denyE"}
ToolResolvers == {"approveT", "denyT", "releaseT"}
Resolvers == ExecuteResolvers \cup ToolResolvers

Decision(p) == IF p \in {"approveE", "approveT", "releaseT"} THEN "approved" ELSE "denied"

VARIABLES
    eStatus,      \* approvals.status of E
    rStatus,      \* runs.status of R (the projection)
    rCancelled,   \* the user cancelled R
    eResolved,    \* approval.resolved events appended for E
    tStatus,      \* approvals.status of T
    sStatus,      \* runs.status of S
    tResolved,    \* approval.resolved events appended for T
    toolRan,      \* the hook read `approved` and ran the tool
    hookDone,     \* the hook has its answer
    pc            \* each resolver's step

vars == <<eStatus, rStatus, rCancelled, eResolved, tStatus, sStatus, tResolved, toolRan, hookDone, pc>>

Init ==
    /\ eStatus = "pending"
    /\ rStatus = "pending_approval"
    /\ rCancelled = FALSE
    /\ eResolved = 0
    /\ tStatus = "pending"
    /\ sStatus = "running"
    /\ tResolved = 0
    /\ toolRan = FALSE
    /\ hookDone = FALSE
    /\ pc = [p \in Resolvers |-> "guard"]

Waiting(status) == status \in {"pending_approval", "queued"}
Terminal(status) == status \in {"completed", "failed", "cancelled"}

(* --- execute approval E ------------------------------------------------ *)

\* As-is: the guards (`status == pending`, the run waiting) are plain reads.
ExecuteGuard(p) ==
    /\ ~FixExecuteAtomic
    /\ pc[p] = "guard"
    /\ pc' = [pc EXCEPT ![p] = IF eStatus = "pending" /\ Waiting(rStatus) THEN "write" ELSE "done"]
    /\ UNCHANGED <<eStatus, rStatus, rCancelled, eResolved, tStatus, sStatus, tResolved, toolRan, hookDone>>

\* As-is: `set_decision`, unconditional.
ExecuteWrite(p) ==
    /\ pc[p] = "write"
    /\ eStatus' = Decision(p)
    /\ pc' = [pc EXCEPT ![p] = "events"]
    /\ UNCHANGED <<rStatus, rCancelled, eResolved, tStatus, sStatus, tResolved, toolRan, hookDone>>

\* As-is: `approval.resolved` and the run event, appended later in their own transaction.
ExecuteEvents(p) ==
    /\ pc[p] = "events"
    /\ eResolved' = eResolved + 1
    /\ rStatus' = IF Decision(p) = "approved" THEN "queued" ELSE "cancelled"
    /\ pc' = [pc EXCEPT ![p] = "done"]
    /\ UNCHANGED <<eStatus, rCancelled, tStatus, sStatus, tResolved, toolRan, hookDone>>

\* Fixed: under the workstream lock the run is read again, the row is claimed with
\* `where status = 'pending'`, and the events are appended, all in one transaction.
ExecuteAtomic(p) ==
    /\ FixExecuteAtomic
    /\ pc[p] = "guard"
    /\ IF eStatus = "pending" /\ Waiting(rStatus)
          THEN /\ eStatus' = Decision(p)
               /\ eResolved' = eResolved + 1
               /\ rStatus' = IF Decision(p) = "approved" THEN "queued" ELSE "cancelled"
          ELSE UNCHANGED <<eStatus, eResolved, rStatus>>
    /\ pc' = [pc EXCEPT ![p] = "done"]
    /\ UNCHANGED <<rCancelled, tStatus, sStatus, tResolved, toolRan, hookDone>>

\* cancel_run: under the workstream lock, only a run that has not ended.
CancelRun ==
    /\ ~Terminal(rStatus)
    /\ ~rCancelled
    /\ rStatus' = "cancelled"
    /\ rCancelled' = TRUE
    /\ UNCHANGED <<eStatus, eResolved, tStatus, sStatus, tResolved, toolRan, hookDone, pc>>

\* The dispatcher leases a queued run; the worker starts it.
LeaseRun ==
    /\ rStatus = "queued"
    /\ rStatus' = "leased"
    /\ UNCHANGED <<eStatus, rCancelled, eResolved, tStatus, sStatus, tResolved, toolRan, hookDone, pc>>

(* --- tool approval T --------------------------------------------------- *)

\* Both before and after the fix: the row is pending and run S is live.
ToolGuard(p) ==
    /\ pc[p] = "guard"
    /\ pc' = [pc EXCEPT ![p] = IF tStatus = "pending" /\ sStatus = "running" THEN "write" ELSE "done"]
    /\ UNCHANGED <<eStatus, rStatus, rCancelled, eResolved, tStatus, sStatus, tResolved, toolRan, hookDone>>

\* As-is the write is unconditional; fixed, it claims the row or gives up.
ToolWrite(p) ==
    /\ pc[p] = "write"
    /\ IF FixToolClaim /\ tStatus # "pending"
          THEN /\ pc' = [pc EXCEPT ![p] = "done"]
               /\ UNCHANGED tStatus
          ELSE /\ tStatus' = Decision(p)
               /\ pc' = [pc EXCEPT ![p] = "events"]
    /\ UNCHANGED <<eStatus, rStatus, rCancelled, eResolved, sStatus, tResolved, toolRan, hookDone>>

ToolEvents(p) ==
    /\ pc[p] = "events"
    /\ tResolved' = tResolved + 1
    /\ pc' = [pc EXCEPT ![p] = "done"]
    /\ UNCHANGED <<eStatus, rStatus, rCancelled, eResolved, tStatus, sStatus, toolRan, hookDone>>

\* The hook polls `GET /api/agent/tools/approval/{id}` while its run is live.
HookReads ==
    /\ ~hookDone
    /\ sStatus = "running"
    /\ tStatus # "pending"
    /\ hookDone' = TRUE
    /\ toolRan' = (tStatus = "approved")
    /\ UNCHANGED <<eStatus, rStatus, rCancelled, eResolved, tStatus, sStatus, tResolved, pc>>

\* Run S ends (completes, fails, is cancelled or its hook times out).
RunEnds ==
    /\ sStatus = "running"
    /\ sStatus' = "completed"
    /\ UNCHANGED <<eStatus, rStatus, rCancelled, eResolved, tStatus, tResolved, toolRan, hookDone, pc>>

Next ==
    \/ \E p \in ExecuteResolvers : ExecuteGuard(p) \/ ExecuteWrite(p) \/ ExecuteEvents(p) \/ ExecuteAtomic(p)
    \/ \E p \in ToolResolvers : ToolGuard(p) \/ ToolWrite(p) \/ ToolEvents(p)
    \/ CancelRun \/ LeaseRun \/ HookReads \/ RunEnds

Spec == Init /\ [][Next]_vars

(* --- rules ------------------------------------------------------------- *)

TypeOK ==
    /\ eStatus \in {"pending", "approved", "denied"}
    /\ tStatus \in {"pending", "approved", "denied"}
    /\ rStatus \in {"pending_approval", "queued", "leased", "cancelled"}
    /\ sStatus \in {"running", "completed"}
    /\ eResolved \in 0..2 /\ tResolved \in 0..3

\* An approval is answered once: one decision, one `approval.resolved`.
DecidedOnce == eResolved <= 1 /\ tResolved <= 1

\* A run only waits for, or runs on, an approval that says yes, and never after the user cancelled it.
DeniedRunNeverRuns ==
    rStatus \in {"queued", "leased"} => (eStatus = "approved" /\ ~rCancelled)

\* The agent runs a tool only on an answer that stays `approved`.
ToolRunsOnlyIfApproved == toolRan => tStatus = "approved"

\* Auto-merge (review.rs merge_change) waits on pending approvals; each one it waits on
\* must still be answerable, or the workstream can never merge. `resolve` refuses a tool
\* approval whose run ended and an execute approval whose run is no longer waiting.
Answerable(a) == IF a = "E" THEN Waiting(rStatus) ELSE sStatus = "running"
PendingOf(a) == IF a = "E" THEN eStatus = "pending" ELSE tStatus = "pending"
HoldsMerge(a) == PendingOf(a) /\ (FixMergeGate => Answerable(a))
MergeWaitsOnlyOnAnswerable == \A a \in {"E", "T"} : HoldsMerge(a) => Answerable(a)

=============================================================================
