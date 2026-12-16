---------------------------- MODULE TicketStart ----------------------------
(***************************************************************************)
(* Product to engineering: a planned ticket in a project whose workflow    *)
(* has a Discovery node becomes an engineering worker.                     *)
(*                                                                         *)
(*   S1, S2  two starts of the ticket by a person (a drag to In Progress,  *)
(*           voice, the New-task window): board_start.rs start_ticket ->   *)
(*           auto_start -> start_now. The start delivers `ticket.ready`;   *)
(*           the Discovery node queues a discovery turn and the start is   *)
(*           held (plugins/discovery.rs handle_ticket_ready).              *)
(*   D1, D2  a discovery turn finishing ready: it records `proceed` on the *)
(*           ticket and emits `ticket.ready {fromDiscovery}`; Engineering  *)
(*           starts the ticket again with `from_workflow`                  *)
(*           (workflow_dispatch.rs engineering_ticket_ready ->             *)
(*           start_successor). If that start does not start a worker, the  *)
(*           ticket's discovery record says why (`needs_human`,            *)
(*           engineering_not_started).                                     *)
(*   Cancel  the user cancels the ticket.                                  *)
(*                                                                         *)
(* start_ticket reads the status and sets `in_progress` unless it was      *)
(* `in_progress` or `cancelled`; then start_now runs under BOARD_STARTS    *)
(* (one start at a time in the server process): it refuses a cancelled    *)
(* ticket, answers `already_running` when the ticket has active work, and  *)
(* otherwise runs the discovery gate or creates the worker                 *)
(* (tasks.rs create_task: a cancelled check, then the transaction that     *)
(* inserts the workstream).                                                *)
(***************************************************************************)
EXTENDS Naturals

CONSTANTS
    FixStatusMove,     \* start_ticket reads and moves the status in one transaction, the row locked
    FixCreateCheck,    \* create_task re-checks `cancelled` inside its transaction, the ticket row locked
    FixOneDiscovery,   \* the Discovery node queues no turn while one is pending for the ticket
    FixKeepVerdict     \* a ready verdict whose start is refused leaves the record alone while the ticket has work

Starters == {"S1", "S2"}
Turns == {"D1", "D2"}
Procs == Starters \cup Turns
TurnIndex(d) == IF d = "D1" THEN 1 ELSE 2

VARIABLES
    status,          \* project_tasks.status
    cancelled,       \* the user cancelled the ticket
    workers,         \* workstreams created for the ticket
    lateWorker,      \* a worker was created after the user cancelled
    discovery,       \* project_tasks.discovery status
    enqueued,        \* discovery turns queued for the ticket
    finished,        \* discovery turns that have finished
    lock,            \* who holds BOARD_STARTS
    prev,            \* the status each start read
    pc

vars == <<status, cancelled, workers, lateWorker, discovery, enqueued, finished, lock, prev, pc>>

Init ==
    /\ status = "planned"
    /\ cancelled = FALSE
    /\ workers = 0
    /\ lateWorker = FALSE
    /\ discovery = "none"
    /\ enqueued = 0
    /\ finished = 0
    /\ lock = "none"
    /\ prev = [p \in Procs |-> "none"]
    /\ pc = [p \in Procs |-> IF p \in Starters THEN "status" ELSE "waiting"]

Goto(p, step) == pc' = [pc EXCEPT ![p] = step]
Moves(s) == s \notin {"in_progress", "cancelled"}

(* --- start_ticket --------------------------------------------------------- *)
StatusRead(p) ==
    /\ ~FixStatusMove /\ pc[p] = "status"
    /\ prev' = [prev EXCEPT ![p] = status]
    /\ Goto(p, IF Moves(status) THEN "status_write" ELSE "lock")
    /\ UNCHANGED <<status, cancelled, workers, lateWorker, discovery, enqueued, finished, lock>>

StatusWrite(p) ==
    /\ pc[p] = "status_write"
    /\ status' = "in_progress"
    /\ Goto(p, "lock")
    /\ UNCHANGED <<cancelled, workers, lateWorker, discovery, enqueued, finished, lock, prev>>

StatusMove(p) ==
    /\ FixStatusMove /\ pc[p] = "status"
    /\ prev' = [prev EXCEPT ![p] = status]
    /\ status' = IF Moves(status) THEN "in_progress" ELSE status
    /\ Goto(p, "lock")
    /\ UNCHANGED <<cancelled, workers, lateWorker, discovery, enqueued, finished, lock>>

Lock(p) ==
    /\ pc[p] = "lock" /\ lock = "none"
    /\ lock' = p
    /\ Goto(p, "gate")
    /\ UNCHANGED <<status, cancelled, workers, lateWorker, discovery, enqueued, finished, prev>>

Release(p, step) == /\ lock' = "none" /\ Goto(p, step)

Refused(p) == status = "cancelled" \/ prev[p] = "cancelled"
Pending == enqueued - finished

(* --- start_now, a person's start: the discovery gate holds it --------------- *)
StarterGate(p) ==
    /\ p \in Starters /\ pc[p] = "gate"
    /\ IF Refused(p) \/ workers > 0
          THEN UNCHANGED enqueued
          ELSE enqueued' = IF FixOneDiscovery /\ Pending > 0 THEN enqueued ELSE enqueued + 1
    /\ Release(p, "done")
    /\ UNCHANGED <<status, cancelled, workers, lateWorker, discovery, finished, prev>>

(* --- a discovery turn finishes ready ---------------------------------------- *)
TurnFinishes(d) ==
    /\ pc[d] = "waiting" /\ enqueued >= TurnIndex(d) /\ finished = TurnIndex(d) - 1
    /\ finished' = finished + 1
    /\ discovery' = "proceed"
    /\ Goto(d, "status")
    /\ UNCHANGED <<status, cancelled, workers, lateWorker, enqueued, lock, prev>>

\* engineering_not_started; fixed, it first looks for the ticket's active work.
NotStarted(d) == IF FixKeepVerdict /\ workers > 0 THEN UNCHANGED discovery ELSE discovery' = "needs_human"

\* start_now with `from_workflow`: no discovery gate.
TurnGate(d) ==
    /\ d \in Turns /\ pc[d] = "gate"
    /\ CASE Refused(d) -> /\ NotStarted(d) /\ Release(d, "done")
         [] workers > 0 -> /\ NotStarted(d) /\ Release(d, "done")
         [] OTHER -> /\ Goto(d, IF FixCreateCheck THEN "create" ELSE "create_check")
                     /\ UNCHANGED <<discovery, lock>>
    /\ UNCHANGED <<status, cancelled, workers, lateWorker, enqueued, finished, prev>>

CreateCheck(d) ==
    /\ pc[d] = "create_check"
    /\ IF status = "cancelled"
          THEN /\ NotStarted(d) /\ Release(d, "done")
          ELSE /\ Goto(d, "create_insert") /\ UNCHANGED <<discovery, lock>>
    /\ UNCHANGED <<status, cancelled, workers, lateWorker, enqueued, finished, prev>>

Insert ==
    /\ workers' = workers + 1
    /\ lateWorker' = (lateWorker \/ cancelled)

CreateInsert(d) ==
    /\ pc[d] = "create_insert"
    /\ Insert
    /\ Release(d, "done")
    /\ UNCHANGED <<status, cancelled, discovery, enqueued, finished, prev>>

CreateAtomic(d) ==
    /\ pc[d] = "create"
    /\ IF status = "cancelled"
          THEN /\ NotStarted(d) /\ UNCHANGED <<workers, lateWorker>>
          ELSE /\ Insert /\ UNCHANGED discovery
    /\ Release(d, "done")
    /\ UNCHANGED <<status, cancelled, enqueued, finished, prev>>

Cancel ==
    /\ ~cancelled
    /\ cancelled' = TRUE
    /\ status' = "cancelled"
    /\ UNCHANGED <<workers, lateWorker, discovery, enqueued, finished, lock, prev, pc>>

Next ==
    \/ Cancel
    \/ \E p \in Procs : StatusRead(p) \/ StatusWrite(p) \/ StatusMove(p) \/ Lock(p)
    \/ \E p \in Starters : StarterGate(p)
    \/ \E d \in Turns : TurnFinishes(d) \/ TurnGate(d) \/ CreateCheck(d) \/ CreateInsert(d) \/ CreateAtomic(d)

Spec == Init /\ [][Next]_vars

(* --- rules ------------------------------------------------------------- *)

TypeOK ==
    /\ status \in {"planned", "in_progress", "cancelled"}
    /\ discovery \in {"none", "proceed", "needs_human"}
    /\ workers \in 0..2 /\ enqueued \in 0..2 /\ finished \in 0..2

\* A ticket the user cancelled never gets a worker afterwards.
CancelledTicketGetsNoWorker == ~lateWorker

\* One worker per ticket.
OneWorker == workers <= 1

\* Discovery judges a ticket once at a time: a second start does not queue another turn.
OneDiscoveryAtATime == Pending <= 1

\* The ticket's discovery record never says engineering could not start while it is running.
DiscoveryAgreesWithWork == workers > 0 => discovery # "needs_human"

=============================================================================
