----------------------------- MODULE Delivery -----------------------------
(***************************************************************************)
(* Engineering to product: from the end of an engineering run to the      *)
(* ticket being Done. One ticket, one workstream, its run.                 *)
(*                                                                         *)
(* Processes (each a sequence of steps; every await on the database or    *)
(* the forge is a step boundary):                                          *)
(*   C  run completion (run_completion.rs complete_run -> auto_open_change *)
(*      in workstream_lifecycle.rs). It decides from the workstream row it *)
(*      read when the run ended: no pull request yet -> open one; one open *)
(*      -> push and publish `pr.updated`.                                  *)
(*   O  the user's `workstream.openChange` (open_change -> open_change_for)*)
(*   R  the review approving without merging: the ticket goes In Review    *)
(*      (review.rs board -> change_request.rs                              *)
(*      advance_project_task_for_delivery).                                *)
(*   M  the review's auto-merge (integration.rs integrate): the forge      *)
(*      merges, then record_merged_change.                                 *)
(*   P  the change-sync poller (integration.rs sync_all, every 30 s): a    *)
(*      workstream not `done` whose pull request the forge says is merged  *)
(*      is reconciled and recorded, again and again until it is.           *)
(* The server may restart once at any point: every process in flight      *)
(* stops; the poller starts again; the run is already `completed`, so     *)
(* recovery does not finish C (lease_fence.rs recover).                    *)
(*                                                                         *)
(* Recording a merge is: `change.observed` merged, `workstream.integrated` *)
(* (the projection makes the workstream `done`), the ticket to Done,       *)
(* `pr.merged` to the workflow. Moving the ticket reads its status, then   *)
(* writes the new one unconditionally.                                     *)
(***************************************************************************)
EXTENDS Naturals

CONSTANTS
    FixAdvance,        \* the ticket moves with one `update ... where status = any(allowed)`
    FixRecordOnce,     \* `workstream.integrated` is appended only by the first to record the merge, under the workstream lock
    FixDoneFirst,      \* the ticket goes Done before the workstream is recorded `done`, so a restart in between is retried
    FixOpenOnce,       \* opening the pull request is serialised per workstream and re-reads `pr_url`
    FixFreshPublish    \* `pr.opened`/`pr.updated` are not published for a workstream already `done`

Openers == {"C", "O"}
Recorders == {"M", "P"}
Procs == {"C", "O", "R", "M", "P"}

VARIABLES
    ticket,          \* project_tasks.status
    wasDone,         \* the ticket has been Done
    forge,           \* the forge's pull request: none, open, merged
    prCreated,       \* createChangeRequest calls that opened one
    prUrl,           \* workstreams.pr_url is recorded
    wsDone,          \* `workstream.integrated` appended: the workstream is `done`
    integrated,      \* `workstream.integrated` events
    mergedEvents,    \* `pr.merged` deliveries
    lateEvent,       \* a `pr.opened`/`pr.updated` was published for a `done` workstream
    runEnded,        \* the engineering run has ended (C may start)
    snapUrl,         \* C's copy of pr_url, read when the run ended
    seen,            \* what each process read before writing the ticket
    lock,            \* who holds the open-change lock (FixOpenOnce)
    restarted,       \* the server restarted
    pc

vars == <<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted, pc>>

Init ==
    /\ ticket = "in_progress"
    /\ wasDone = FALSE
    /\ forge = "none"
    /\ prCreated = 0
    /\ prUrl = FALSE
    /\ wsDone = FALSE
    /\ integrated = 0
    /\ mergedEvents = 0
    /\ lateEvent = FALSE
    /\ runEnded = FALSE
    /\ snapUrl = FALSE
    /\ seen = [p \in Procs |-> "none"]
    /\ lock = "none"
    /\ restarted = FALSE
    /\ pc = [p \in Procs |-> "idle"]

Allowed(next) == IF next = "done" THEN {"in_progress", "in_review"} ELSE {"in_progress"}

SetTicket(next) ==
    /\ ticket' = next
    /\ wasDone' = (wasDone \/ next = "done")

Goto(p, step) == pc' = [pc EXCEPT ![p] = step]

(* --- moving the ticket: read, then write (as-is) or one statement (fixed) *)
AdvanceRead(p, next, after) ==
    /\ ~FixAdvance
    /\ seen' = [seen EXCEPT ![p] = ticket]
    /\ Goto(p, IF ticket \in Allowed(next) THEN after[1] ELSE after[2])
    /\ UNCHANGED <<ticket, wasDone>>

AdvanceAtomic(p, next, after) ==
    /\ FixAdvance
    /\ IF ticket \in Allowed(next) THEN SetTicket(next) ELSE UNCHANGED <<ticket, wasDone>>
    /\ Goto(p, after)
    /\ UNCHANGED seen

Others(vs) == UNCHANGED vs

(* --- C: run completion ------------------------------------------------- *)
RunEnds ==
    /\ ~runEnded /\ ~restarted
    /\ runEnded' = TRUE
    /\ snapUrl' = prUrl
    /\ Goto("C", IF prUrl THEN "c_update" ELSE IF FixOpenOnce THEN "o_lock" ELSE "o_create")
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, seen, lock, restarted>>)

\* Push to the open pull request and publish `pr.updated`.
CUpdate ==
    /\ pc["C"] = "c_update"
    /\ IF FixFreshPublish /\ wsDone THEN UNCHANGED lateEvent ELSE lateEvent' = (lateEvent \/ wsDone)
    /\ Goto("C", "done")
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, runEnded, snapUrl, seen, lock, restarted>>)

(* --- O: the user opens the change request ------------------------------ *)
UserOpens ==
    /\ pc["O"] = "idle" /\ ~restarted
    /\ IF FixOpenOnce
          THEN Goto("O", "o_lock")
          ELSE Goto("O", IF prUrl THEN "done" ELSE "o_create")
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)

\* Fixed: take the workstream's open lock and re-read pr_url under it. One opened
\* meanwhile was pushed and announced by its opener, so C stops.
OpenLock(p) ==
    /\ pc[p] = "o_lock"
    /\ lock = "none"
    /\ IF prUrl
          THEN /\ Goto(p, "done")
               /\ UNCHANGED lock
          ELSE /\ lock' = p
               /\ Goto(p, "o_create")
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, restarted>>)

\* createChangeRequest, then `change.opened` records pr_url. A restart between the
\* two is left out (see README).
OpenCreate(p) ==
    /\ pc[p] = "o_create"
    /\ forge' = IF forge = "none" THEN "open" ELSE forge
    /\ prCreated' = prCreated + 1
    /\ prUrl' = TRUE
    /\ lock' = IF lock = p THEN "none" ELSE lock
    /\ Goto(p, IF FixAdvance THEN "o_advance" ELSE "o_advance_read")
    /\ Others(<<ticket, wasDone, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, restarted>>)

OpenAdvance(p) ==
    \/ /\ pc[p] = "o_advance_read"
       /\ AdvanceRead(p, "in_review", <<"o_advance_write", "o_publish">>)
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, lock, restarted>>)
    \/ /\ pc[p] = "o_advance_write"
       /\ SetTicket("in_review")
       /\ Goto(p, "o_publish")
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)
    \/ /\ pc[p] = "o_advance"
       /\ AdvanceAtomic(p, "in_review", "o_publish")
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, lock, restarted>>)

OpenPublish(p) ==
    /\ pc[p] = "o_publish"
    /\ IF FixFreshPublish /\ wsDone THEN UNCHANGED lateEvent ELSE lateEvent' = (lateEvent \/ wsDone)
    /\ Goto(p, "done")
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, runEnded, snapUrl, seen, lock, restarted>>)

(* --- R: the review approves without merging ---------------------------- *)
ReviewApproves ==
    /\ pc["R"] = "idle" /\ ~restarted /\ prUrl
    /\ Goto("R", IF FixAdvance THEN "r_advance" ELSE "r_advance_read")
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)

ReviewAdvance ==
    \/ /\ pc["R"] = "r_advance_read"
       /\ AdvanceRead("R", "in_review", <<"r_advance_write", "done">>)
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, lock, restarted>>)
    \/ /\ pc["R"] = "r_advance_write"
       /\ SetTicket("in_review")
       /\ Goto("R", "done")
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)
    \/ /\ pc["R"] = "r_advance"
       /\ AdvanceAtomic("R", "in_review", "done")
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, lock, restarted>>)

(* --- M and P: recording the merge -------------------------------------- *)
FirstRecordStep == IF FixDoneFirst THEN (IF FixAdvance THEN "m_advance" ELSE "m_advance_read") ELSE "m_integrated"

ReviewMerges ==
    /\ pc["M"] = "idle" /\ ~restarted /\ prUrl /\ forge = "open"
    /\ forge' = "merged"
    /\ Goto("M", FirstRecordStep)
    /\ Others(<<ticket, wasDone, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)

\* reconcile_merged_change reads the workstream (`status == done` -> already done),
\* then fetches and fast-forwards the mirror before it records.
PollerSees ==
    /\ pc["P"] = "idle"
    /\ prUrl /\ ~wsDone /\ forge = "merged"
    /\ Goto("P", "p_reconcile")
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)

PollerReconciles ==
    /\ pc["P"] = "p_reconcile"
    /\ Goto("P", IF wsDone THEN "idle" ELSE FirstRecordStep)
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)

AfterIntegrated == IF FixDoneFirst THEN "m_event" ELSE (IF FixAdvance THEN "m_advance" ELSE "m_advance_read")
AfterAdvance == IF FixDoneFirst THEN "m_integrated" ELSE "m_event"
Finish(p) == IF p = "P" THEN "idle" ELSE "done"

RecordIntegrated(p) ==
    /\ pc[p] = "m_integrated"
    /\ IF FixRecordOnce /\ wsDone
          THEN /\ Goto(p, Finish(p))
               /\ UNCHANGED <<wsDone, integrated>>
          ELSE /\ wsDone' = TRUE
               /\ integrated' = integrated + 1
               /\ Goto(p, AfterIntegrated)
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)

RecordAdvance(p) ==
    \/ /\ pc[p] = "m_advance_read"
       /\ AdvanceRead(p, "done", <<"m_advance_write", AfterAdvance>>)
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, lock, restarted>>)
    \/ /\ pc[p] = "m_advance_write"
       /\ SetTicket("done")
       /\ Goto(p, AfterAdvance)
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)
    \/ /\ pc[p] = "m_advance"
       /\ AdvanceAtomic(p, "done", AfterAdvance)
       /\ Others(<<forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, lock, restarted>>)

RecordEvent(p) ==
    /\ pc[p] = "m_event"
    /\ mergedEvents' = mergedEvents + 1
    /\ Goto(p, Finish(p))
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, lateEvent, runEnded, snapUrl, seen, lock, restarted>>)

(* --- the server restarts ----------------------------------------------- *)
Restart ==
    /\ ~restarted
    /\ restarted' = TRUE
    /\ pc' = [p \in Procs |-> IF p = "P" THEN "idle" ELSE IF pc[p] = "idle" THEN "idle" ELSE "done"]
    /\ lock' = "none"
    /\ Others(<<ticket, wasDone, forge, prCreated, prUrl, wsDone, integrated, mergedEvents, lateEvent, runEnded, snapUrl, seen>>)

Next ==
    \/ RunEnds \/ CUpdate \/ UserOpens \/ ReviewApproves \/ ReviewAdvance \/ ReviewMerges
    \/ PollerSees \/ PollerReconciles \/ Restart
    \/ \E p \in Openers : OpenLock(p) \/ OpenCreate(p) \/ OpenAdvance(p) \/ OpenPublish(p)
    \/ \E p \in Recorders : RecordIntegrated(p) \/ RecordAdvance(p) \/ RecordEvent(p)

Spec == Init /\ [][Next]_vars

(* --- rules ------------------------------------------------------------- *)

TypeOK ==
    /\ ticket \in {"in_progress", "in_review", "done"}
    /\ forge \in {"none", "open", "merged"}
    /\ prCreated \in 0..2 /\ integrated \in 0..3 /\ mergedEvents \in 0..3

\* "The workstream is done, its ticket Done" happens once: one `workstream.integrated`, one `pr.merged`.
MergeRecordedOnce == integrated <= 1 /\ mergedEvents <= 1

\* A Done ticket is never moved back by the platform.
DoneTicketStaysDone == wasDone => ticket = "done"

\* One pull request per workstream.
OnePullRequest == prCreated <= 1

\* No `pr.opened`/`pr.updated` for a workstream whose merge is recorded: the review would start over on merged work.
NoChangeEventAfterMerge == ~lateEvent

\* Once nothing is left to run, a merged pull request has its ticket Done.
Quiescent ==
    /\ \A p \in {"C", "O", "R", "M"} : pc[p] \in {"idle", "done"}
    /\ pc["P"] = "idle"
    /\ ~(prUrl /\ ~wsDone /\ forge = "merged")
MergedTicketIsDone == Quiescent /\ forge = "merged" => ticket = "done"

=============================================================================
