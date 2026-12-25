--------------------------- MODULE RunLeftovers ---------------------------
(***************************************************************************)
(* What the end of a run leaves on its workstream: the messages that came  *)
(* while it worked and start the next run, the change that must be opened  *)
(* on the forge, and the signal that tells the rest of the server and the  *)
(* plugins. Each is stored with the ending and goes when it is done.       *)
(*                                                                         *)
(* People write at any moment and may stop the run. The control plane can  *)
(* crash at any step, which empties its memory; a run goes on without it.  *)
(*                                                                         *)
(* Mutation puts back one thing the code did before, or one easy mistake,  *)
(* so that every rule is shown to be able to fail (check.sh, README.md).   *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS Messages, Receivers, MaxFaults, Mutation

Mutations == {"none",
              "decided_before_lock",  \* whether a message starts a run is read first and acted on later
              "interrupted_is_over",  \* the next run starts while the work of the one it interrupted is being kept
              "messages_in_memory",   \* only the task that follows an ending delivers what waited
              "delivered_in_steps",   \* the run starts, and that its messages are given is stored later
              "stop_holds_nothing",   \* after a stop the messages that waited start a run
              "opening_in_memory",    \* only the task that follows an ending knows it must open the change
              "marked_first",         \* a signal counts as handled before it is
              "failure_is_handled",   \* a signal counts as handled when its receiver failed
              "no_signal_key"}        \* a receiver cannot tell that it had the signal
ASSUME Mutation \in Mutations

VARIABLES
    live,      \* how many runs work on the workstream
    interrupted, \* a message stopped the run, whose work is kept until its ending is stored
    msg,       \* m -> "unsent" / "starts" or "waits", as was read / "waiting" / "held" by a stop / "given"
    had,       \* m -> how many runs were given it
    stopped,   \* someone stopped the run, and nobody wrote since
    change,    \* "none" / "due", which only memory knows / "owed" / "open"
    signal,    \* "none" / "stored"
    acted,     \* r -> how often receiver r did what the signal asks for
    marked,    \* the receivers that are stored as having handled it
    \* the control plane, and its memory, which is gone after a crash
    up,
    following, \* the task that follows an ending
    toSettle,  \* messages a run has, which is not stored yet
    handing,   \* receivers that are being handed the signal
    faults

work == <<live, interrupted, msg, had, stopped, change>>
sig  == <<signal, acted, marked>>
mem  == <<following, toSettle, handing>>
vars == <<work, sig, mem, up, faults>>

Init ==
    /\ live = 0 /\ interrupted = FALSE /\ stopped = FALSE /\ change = "none"
    /\ msg = [m \in Messages |-> "unsent"] /\ had = [m \in Messages |-> 0]
    /\ signal = "none" /\ acted = [r \in Receivers |-> 0] /\ marked = {}
    /\ up = TRUE /\ following = FALSE /\ toSettle = {} /\ handing = {}
    /\ faults = 0

Fault == faults < MaxFaults /\ faults' = faults + 1

In(state) == {m \in Messages : msg[m] = state}

---------------------------------------------------------------------------
(* Messages *)

Clear == live = 0 /\ In("waiting") = {} /\ In("held") = {}

(* A message starts a run, or waits and takes along what a stop held. *)
Settled(m, starts) ==
    /\ stopped' = FALSE
    /\ IF starts
       THEN /\ live' = live + 1
            /\ msg' = [msg EXCEPT ![m] = "given"]
            /\ had' = [had EXCEPT ![m] = @ + 1]
       ELSE /\ msg' = [n \in Messages |-> IF n = m \/ msg[n] = "held" THEN "waiting" ELSE msg[n]]
            /\ UNCHANGED <<live, had>>

Write(m) ==
    /\ up /\ msg[m] = "unsent"
    /\ IF Mutation = "decided_before_lock"
       THEN msg' = [msg EXCEPT ![m] = IF Clear THEN "starts" ELSE "waits"] /\ UNCHANGED <<live, had, stopped>>
       ELSE Settled(m, Clear)
    /\ UNCHANGED <<interrupted, change, sig, mem, up, faults>>

ActOnWhatWasRead(m) ==
    /\ up /\ msg[m] \in {"starts", "waits"}
    /\ Settled(m, msg[m] = "starts")
    /\ UNCHANGED <<interrupted, change, sig, mem, up, faults>>

(* A message that waits may stop the run, which then keeps what it did. *)
Interrupt ==
    /\ up /\ live > 0 /\ In("waiting") # {} /\ ~interrupted
    /\ interrupted' = TRUE
    /\ UNCHANGED <<live, msg, had, stopped, change, sig, mem, up, faults>>

(* The next run takes everything that waits. *)
Deliver ==
    /\ up /\ In("waiting") # {}
    /\ live = 0 \/ (Mutation = "interrupted_is_over" /\ interrupted)
    /\ Mutation = "messages_in_memory" => following
    /\ live' = live + 1
    /\ had' = [m \in Messages |-> IF msg[m] = "waiting" /\ had[m] < 2 THEN had[m] + 1 ELSE had[m]]
    /\ IF Mutation = "delivered_in_steps"
       THEN toSettle' = In("waiting") /\ UNCHANGED msg
       ELSE msg' = [m \in Messages |-> IF msg[m] = "waiting" THEN "given" ELSE msg[m]] /\ UNCHANGED toSettle
    /\ following' = FALSE
    /\ UNCHANGED <<interrupted, stopped, change, sig, handing, up, faults>>

SettleLater ==
    /\ toSettle # {}
    /\ toSettle' = {}
    /\ msg' = [m \in Messages |-> IF m \in toSettle THEN "given" ELSE msg[m]]
    /\ UNCHANGED <<live, interrupted, had, stopped, change, sig, following, handing, up, faults>>

---------------------------------------------------------------------------
(* Endings *)

End ==
    /\ up /\ live > 0
    /\ live' = live - 1 /\ interrupted' = FALSE
    /\ change' = IF Mutation = "opening_in_memory" THEN "due" ELSE "owed"
    /\ signal' = "stored"
    /\ following' = TRUE
    /\ UNCHANGED <<msg, had, stopped, acted, marked, toSettle, handing, up, faults>>

Stop ==
    /\ up /\ live > 0
    /\ Fault
    /\ live' = 0 /\ interrupted' = FALSE /\ stopped' = TRUE
    /\ msg' = [m \in Messages |-> IF msg[m] = "waiting" /\ Mutation # "stop_holds_nothing" THEN "held" ELSE msg[m]]
    /\ UNCHANGED <<had, change, sig, mem, up>>

(* A forge gives back the change it already has for the branch. *)
Open ==
    /\ up
    /\ change = "owed" \/ (change = "due" /\ following)
    /\ change' = "open"
    /\ UNCHANGED <<live, interrupted, msg, had, stopped, sig, mem, up, faults>>

---------------------------------------------------------------------------
(* The signal *)

Act(r) == acted' = [acted EXCEPT ![r] = IF @ = 0 \/ (Mutation = "no_signal_key" /\ @ < 2) THEN @ + 1 ELSE @]

Hand(r) ==
    /\ up /\ signal = "stored" /\ r \notin marked /\ r \notin handing
    /\ handing' = handing \cup {r}
    /\ IF Mutation = "marked_first"
       THEN marked' = marked \cup {r} /\ UNCHANGED acted
       ELSE Act(r) /\ UNCHANGED marked
    /\ UNCHANGED <<work, signal, following, toSettle, up, faults>>

Handled(r) ==
    /\ r \in handing
    /\ handing' = handing \ {r}
    /\ IF Mutation = "marked_first"
       THEN Act(r) /\ UNCHANGED marked
       ELSE marked' = marked \cup {r} /\ UNCHANGED acted
    /\ UNCHANGED <<work, signal, following, toSettle, up, faults>>

(* The receiver could not do it now. *)
HandingFails(r) ==
    /\ up /\ signal = "stored" /\ r \notin marked /\ r \notin handing
    /\ Fault
    /\ marked' = IF Mutation = "failure_is_handled" THEN marked \cup {r} ELSE marked
    /\ UNCHANGED <<work, signal, acted, mem, up>>

---------------------------------------------------------------------------
(* Crashing *)

Crash ==
    /\ up /\ Fault
    /\ up' = FALSE
    /\ following' = FALSE /\ toSettle' = {} /\ handing' = {}
    /\ UNCHANGED <<work, sig>>

Boot ==
    /\ ~up
    /\ up' = TRUE
    /\ UNCHANGED <<work, sig, mem, faults>>

Next ==
    \/ \E m \in Messages : Write(m) \/ ActOnWhatWasRead(m)
    \/ Interrupt \/ Deliver \/ SettleLater \/ End \/ Stop \/ Open
    \/ \E r \in Receivers : Hand(r) \/ Handled(r) \/ HandingFails(r)
    \/ Crash \/ Boot

(* That somebody writes or stops a run is not promised. A run ends: its    *)
(* deadline sees to that (DelegationReport.tla).                           *)
Spec ==
    /\ Init /\ [][Next]_vars
    /\ \A m \in Messages : WF_vars(ActOnWhatWasRead(m))
    /\ WF_vars(Deliver) /\ WF_vars(SettleLater) /\ WF_vars(End) /\ WF_vars(Open)
    /\ \A r \in Receivers : WF_vars(Hand(r)) /\ WF_vars(Handled(r))
    /\ WF_vars(Boot)
SafetySpec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* The rules *)

TypeOK ==
    /\ interrupted \in BOOLEAN
    /\ live \in 0..Cardinality(Messages) + 1
    /\ msg \in [Messages -> {"unsent", "starts", "waits", "waiting", "held", "given"}]
    /\ had \in [Messages -> 0..2]
    /\ change \in {"none", "due", "owed", "open"}
    /\ signal \in {"none", "stored"}
    /\ acted \in [Receivers -> 0..2]
    /\ marked \subseteq Receivers /\ handing \subseteq Receivers /\ toSettle \subseteq Messages

(* Two agents never work on one branch, whoever writes when. *)
OneRunAtATime == live <= 1

NoMessageTwice == \A m \in Messages : had[m] <= 1

(* A stop is the last word until somebody writes again. *)
AStopHolds == stopped => live = 0

NoSignalTwice == \A r \in Receivers : acted[r] <= 1

(* Whatever crashes, a message that waits is given to a run, unless a stop holds it, *)
EveryMessageIsGiven == \A m \in Messages : (msg[m] \in {"starts", "waits", "waiting"}) ~> (had[m] > 0 \/ msg[m] = "held")

(* the change of a run that ended is opened, *)
EveryChangeIsOpened == (change \in {"due", "owed"}) ~> (change = "open")

(* and every receiver does what the signal asks for. *)
EverySignalIsHandled == \A r \in Receivers : (signal = "stored") ~> (acted[r] > 0)

(* Must be reachable: a message that a stop held is given to a run later. *)
NeverGivenAfterAStop == ~ (faults > 0 /\ ~stopped /\ In("held") = {} /\ \A m \in Messages : had[m] = 1)
===========================================================================
