--------------------------- MODULE Continuation ---------------------------
(***************************************************************************)
(* Engineering follow-ups: a person's message to a workstream becomes its  *)
(* next run.                                                               *)
(*                                                                         *)
(*   M1, M2  two messages (workstream_messages.rs message_workstream). It  *)
(*           reads the workstream's latest run and records `user.message`; *)
(*           when no run is working it starts the follow-up run           *)
(*           (tasks.rs start_continuation), otherwise the message waits    *)
(*           behind the working run.                                       *)
(*   C       the working run ends (run_completion.rs): `run.completed` is  *)
(*           appended under the workstream lock, then the messages recorded *)
(*           since the run began start one follow-up run.                  *)
(*                                                                         *)
(* Fixed, both starts are one function (start_queued_messages): it starts  *)
(* nothing while a run is working and otherwise reads every message        *)
(* recorded since the latest run began, then inserts one run with them. A  *)
(* per-workstream lock covers a message from its record to its start and  *)
(* a completion's start, so no message is recorded between that read and   *)
(* that insert.                                                            *)
(***************************************************************************)
EXTENDS Naturals

CONSTANTS
    FixQueuedStart,   \* both starts go through start_queued_messages
    FixSerial         \* a message's record and start, and a completion's start, run one at a time per workstream

Msgs == {"M1", "M2"}
Procs == Msgs \cup {"C"}

VARIABLES
    first,      \* the run working when the messages arrive: running or completed
    working,    \* runs of the workstream that are working
    recorded,   \* messages recorded as `user.message`
    since,      \* messages recorded since the latest run began
    applied,    \* how many runs each message started or joined
    taken,      \* the messages a start read and will give its run
    seen,       \* whether each message saw a working run
    serial,     \* who holds the per-workstream start lock
    pc

vars == <<first, working, recorded, since, applied, taken, seen, serial, pc>>

Init ==
    /\ first = "running"
    /\ working = 1
    /\ recorded = {}
    /\ since = {}
    /\ applied = [m \in Msgs |-> 0]
    /\ taken = [p \in Procs |-> {}]
    /\ seen = [m \in Msgs |-> FALSE]
    /\ serial = "none"
    /\ pc = [p \in Procs |-> IF p = "C" THEN "complete" ELSE "read"]

Goto(p, step) == pc' = [pc EXCEPT ![p] = step]
Free(p) == ~FixSerial \/ serial \in {"none", p}
Hold(p) == serial' = IF FixSerial THEN p ELSE "none"
Let(p) == serial' = "none"

(* --- message_workstream ---------------------------------------------------- *)
ReadLatest(m) ==
    /\ pc[m] = "read" /\ Free(m)
    /\ seen' = [seen EXCEPT ![m] = working > 0]
    /\ Hold(m)
    /\ Goto(m, "record")
    /\ UNCHANGED <<first, working, recorded, since, applied, taken>>

Record(m) ==
    /\ pc[m] = "record"
    /\ recorded' = recorded \cup {m}
    /\ since' = since \cup {m}
    /\ IF seen[m] THEN /\ Let(m) /\ Goto(m, "done") ELSE /\ UNCHANGED serial /\ Goto(m, "collect")
    /\ UNCHANGED <<first, working, applied, taken, seen>>

(* --- the start: a message's own, or a completion's queued messages -------- *)
\* As-is a message starts a run with its own text and a completion with what it read; fixed, both read
\* the messages since the latest run began and start nothing while a run is working.
Collect(p) ==
    /\ pc[p] = "collect" /\ Free(p)
    /\ taken' = [taken EXCEPT ![p] = CASE FixQueuedStart /\ working > 0 -> {}
                                       [] FixQueuedStart -> since
                                       [] p = "C" -> recorded
                                       [] OTHER -> {p}]
    /\ Hold(p)
    /\ Goto(p, "insert")
    /\ UNCHANGED <<first, working, recorded, since, applied, seen>>

Insert(p) ==
    /\ pc[p] = "insert"
    /\ IF taken[p] = {} \/ (FixQueuedStart /\ working > 0)
          THEN UNCHANGED <<working, since, applied>>
          ELSE /\ working' = working + 1
               /\ since' = {}
               /\ applied' = [m \in Msgs |-> IF m \in taken[p] THEN applied[m] + 1 ELSE applied[m]]
    /\ Let(p)
    /\ Goto(p, "done")
    /\ UNCHANGED <<first, recorded, taken, seen>>

(* --- run completion -------------------------------------------------------- *)
Complete ==
    /\ pc["C"] = "complete"
    /\ first' = "completed"
    /\ working' = working - 1
    /\ Goto("C", "collect")
    /\ UNCHANGED <<recorded, since, applied, taken, seen, serial>>

Next ==
    \/ Complete
    \/ \E p \in Procs : Collect(p) \/ Insert(p)
    \/ \E m \in Msgs : ReadLatest(m) \/ Record(m)

Spec == Init /\ [][Next]_vars

(* --- rules ------------------------------------------------------------- *)

TypeOK ==
    /\ first \in {"running", "completed"}
    /\ working \in 0..3
    /\ recorded \subseteq Msgs /\ since \subseteq Msgs

\* A workstream has one working run at a time.
OneWorkingRun == working <= 1

\* A message is given to the agent once.
AppliedOnce == \A m \in Msgs : applied[m] <= 1

\* Once everyone is done, every message has started a run or waits behind the working run, which takes it when it ends.
NoLostMessage ==
    (\A p \in Procs : pc[p] = "done") => \A m \in recorded : applied[m] >= 1 \/ (m \in since /\ working > 0)
=============================================================================
