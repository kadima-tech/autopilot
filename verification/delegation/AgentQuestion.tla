-------------------------- MODULE AgentQuestion ---------------------------
(***************************************************************************)
(* An engineer's run asks the user something and gets the answer once. The *)
(* run that asked reads the answer while it works. When it is over, the    *)
(* answer becomes a message, which starts the next run. Until then the     *)
(* work is not over: it is not reported and not reviewed.                  *)
(*                                                                         *)
(* The user can stop or close the work at any moment. The control plane    *)
(* can crash at any step, which empties its memory; a run goes on without  *)
(* it.                                                                     *)
(*                                                                         *)
(* Mutation is one easy mistake.                                           *)
(***************************************************************************)
EXTENDS Naturals

CONSTANTS MaxFaults, Mutation

Mutations == {"none",
              "answer_in_memory",      \* only the task that stores an answer knows that somebody has to get it
              "message_in_steps",      \* the message is stored, that the answer is given is stored later
              "read_keeps_it_owed",    \* a run reads the answer and it still counts as not given
              "sent_while_working",    \* the answer becomes a message although the run that asked still works
              "reported_at_the_end",   \* the run's end is reported although it waits for an answer
              "recovery_ends_it",      \* a restart takes waiting work for work that never got its run
              "stop_keeps_asking",     \* a stop leaves the question open
              "closed_in_silence"}     \* work that is closed while it waits is not reported
ASSUME Mutation \in Mutations

VARIABLES
    run,       \* the run that asked: "working" / "over"
    next,      \* the run that a message started: "none" / "working" / "over"
    question,  \* "none" / "asked" / "answered" / "withdrawn"
    owed,      \* the answer is stored as not given to anybody yet
    message,   \* "none" / "waiting" / "held" by a stop
    copies,    \* how many messages wait
    stopped,   \* the user stopped or closed the work
    reports,   \* how often the work's end was reported
    \* the control plane, and its memory
    up,
    passing,   \* a task that has to hand the answer over
    settling,  \* a message was stored, that the answer is given is not
    faults,
    \* what happened, for the rules only
    read,      \* the run that asked has the answer
    given      \* answers that messages gave to runs

work   == <<run, next, stopped, reports>>
asking == <<question, owed>>
post   == <<message, copies>>
mem    == <<passing, settling>>
ghosts == <<read, given>>
vars   == <<work, asking, post, mem, up, faults, ghosts>>

Init ==
    /\ run = "working" /\ next = "none" /\ stopped = FALSE /\ reports = 0
    /\ question = "none" /\ owed = FALSE
    /\ message = "none" /\ copies = 0
    /\ up = TRUE /\ passing = FALSE /\ settling = FALSE /\ faults = 0
    /\ read = FALSE /\ given = 0

Fault == faults < MaxFaults /\ faults' = faults + 1

Reported == reports' = IF reports < 2 THEN reports + 1 ELSE reports

(* The answer still goes on with the work. *)
Open == question = "asked" \/ owed \/ passing

---------------------------------------------------------------------------
Ask ==
    /\ up /\ run = "working" /\ question = "none"
    /\ question' = "asked"
    /\ UNCHANGED <<work, owed, post, mem, up, faults, ghosts>>

(* The user's answer and that it is owed are one transaction. *)
Answer ==
    /\ up /\ question = "asked"
    /\ question' = "answered"
    /\ IF Mutation = "answer_in_memory" THEN passing' = TRUE /\ UNCHANGED owed
                                        ELSE owed' = TRUE /\ UNCHANGED passing
    /\ UNCHANGED <<work, post, settling, up, faults, ghosts>>

(* A run that reads it again reads the same. *)
Read ==
    /\ up /\ run = "working" /\ question = "answered"
    /\ read' = TRUE
    /\ owed' = (Mutation = "read_keeps_it_owed" /\ owed)
    /\ passing' = FALSE
    /\ UNCHANGED <<work, question, post, settling, up, faults, given>>

RunEnds ==
    /\ up /\ run = "working"
    /\ run' = "over"
    /\ IF Open /\ Mutation # "reported_at_the_end" THEN UNCHANGED reports ELSE Reported
    /\ UNCHANGED <<next, stopped, asking, post, mem, up, faults, ghosts>>

(* The message and that nothing is owed any more are one transaction. *)
HandOver ==
    /\ up /\ (owed \/ passing)
    /\ run = "over" \/ Mutation = "sent_while_working"
    /\ message' = "waiting" /\ copies' = IF copies < 2 THEN copies + 1 ELSE copies
    /\ passing' = FALSE
    /\ IF Mutation = "message_in_steps" THEN ~settling /\ settling' = TRUE /\ UNCHANGED owed
                                        ELSE owed' = FALSE /\ UNCHANGED settling
    /\ UNCHANGED <<work, question, up, faults, ghosts>>

SettleLater ==
    /\ up /\ settling
    /\ settling' = FALSE /\ owed' = FALSE
    /\ UNCHANGED <<work, question, post, passing, up, faults, ghosts>>

Start ==
    /\ up /\ run = "over" /\ next # "working" /\ message = "waiting"
    /\ next' = "working"
    /\ given' = IF given + copies > 2 THEN 2 ELSE given + copies
    /\ message' = "none" /\ copies' = 0
    /\ UNCHANGED <<run, stopped, reports, asking, mem, up, faults, read>>

NextEnds ==
    /\ up /\ next = "working"
    /\ next' = "over"
    /\ Reported
    /\ UNCHANGED <<run, stopped, asking, post, mem, up, faults, ghosts>>

(* Stops the run, or closes work that waits. An answer nobody got is held. *)
Stop ==
    /\ up /\ ~stopped
    /\ run = "working" \/ next = "working" \/ Open \/ message = "waiting"
    /\ Fault
    /\ stopped' = TRUE /\ run' = "over" /\ next' = IF next = "working" THEN "over" ELSE next
    /\ IF Mutation = "closed_in_silence" /\ run = "over" /\ next # "working" THEN UNCHANGED reports ELSE Reported
    /\ question' = IF question = "asked" /\ Mutation # "stop_keeps_asking" THEN "withdrawn" ELSE question
    /\ message' = IF owed \/ message = "waiting" THEN "held" ELSE message
    /\ copies' = IF owed /\ copies < 2 THEN copies + 1 ELSE copies
    /\ owed' = FALSE /\ passing' = FALSE /\ settling' = FALSE
    /\ UNCHANGED <<up, ghosts>>

Crash ==
    /\ up /\ Fault
    /\ up' = FALSE /\ passing' = FALSE /\ settling' = FALSE
    /\ UNCHANGED <<work, asking, post, ghosts>>

Boot ==
    /\ ~up /\ up' = TRUE
    /\ IF Mutation = "recovery_ends_it" /\ run = "over" /\ next = "none" /\ Open /\ reports = 0 THEN Reported ELSE UNCHANGED reports
    /\ UNCHANGED <<run, next, stopped, asking, post, mem, faults, ghosts>>

Next ==
    \/ Ask \/ Answer \/ Read \/ RunEnds \/ HandOver \/ SettleLater
    \/ Start \/ NextEnds \/ Stop \/ Crash \/ Boot

(* That the user answers is not promised. *)
Spec ==
    /\ Init /\ [][Next]_vars
    /\ WF_vars(RunEnds) /\ WF_vars(HandOver) /\ WF_vars(SettleLater)
    /\ WF_vars(Start) /\ WF_vars(NextEnds) /\ WF_vars(Boot)
SafetySpec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
TypeOK ==
    /\ run \in {"working", "over"} /\ next \in {"none", "working", "over"}
    /\ question \in {"none", "asked", "answered", "withdrawn"}
    /\ message \in {"none", "waiting", "held"}
    /\ copies \in 0..2 /\ reports \in 0..2 /\ given \in 0..2
    /\ {owed, stopped, up, passing, settling, read} \subseteq BOOLEAN

(* The work hears an answer from one side only, and once. *)
AnAnswerIsHeardOnce == (IF read THEN 1 ELSE 0) + given + copies <= 1

(* Whoever handed the work over hears one end, *)
OneReport == reports <= 1

(* and not while a run works or an answer would go on with it. *)
ReportMeansOver == reports > 0 => run = "over" /\ next # "working" /\ ~Open /\ message # "waiting"

(* An answer after a stop starts nothing. *)
AStopHolds == stopped => next # "working" /\ question # "asked"

(* Whatever crashes, an answer gets to the work, *)
EveryAnswerIsHeard == (question = "answered") ~> (read \/ given > 0 \/ stopped)

(* and the work ends with a report unless the user is still asked. *)
EveryWorkIsReported == (question # "asked") ~> (reports > 0 \/ question = "asked")

(* Must be reachable: the run that asked reads the answer; *)
NeverReadByItsRun == ~ (read /\ reports = 1 /\ next = "none")

(* the next one starts with it. *)
NeverStartsTheNext == ~ (given = 1 /\ reports = 1 /\ faults = 0)
===========================================================================
