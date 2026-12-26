--------------------------- MODULE TurnMessages ---------------------------
(***************************************************************************)
(* Messages to an agent that works on a workflow node's turn, such as the  *)
(* reviewer. Such a turn takes no input while it runs. A message waits,    *)
(* and becomes part of what the turn is asked: when it starts, or in       *)
(* another pass of the same turn, whose earlier answer is not used. A turn *)
(* that breaks off is tried again as a new turn with the same question.    *)
(*                                                                         *)
(* A message may interrupt the pass that runs. The worker can repeat how a *)
(* pass ended, a turn can break off, and the control plane can crash at    *)
(* any step, which breaks off the turn that was running.                   *)
(*                                                                         *)
(* Mutation puts in one easy mistake, so that every rule is shown to be    *)
(* able to fail (check.sh, README.md).                                     *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS Messages, MaxFaults, Mutation

Mutations == {"none",
              "decided_before_lock",  \* whether the turn still takes messages is read first and acted on later
              "answer_counts",        \* a pass that ends is the answer, whatever waits
              "given_in_steps",       \* a message leaves the queue first and joins the question later
              "next_try_forgets",     \* the next try asks what the first one was asked
              "no_pass_fence",        \* the repeated ending of an earlier pass ends the one that runs
              "late_cancel"}          \* the pass is stopped after the message is stored, without the lock
ASSUME Mutation \in Mutations

VARIABLES
    turn,      \* "queued" / "running" / "broken" off, to be tried again / "answered" / "cancelled"
    msg,       \* m -> "unsent" / "accepted", as was read / "waiting" / "taken" / "asked" / "refused" / "lost"
    knows,     \* the messages in the question the running pass was given
    answer,    \* the messages the answer that counts took into account
    answers,   \* how often an answer was used
    stopping,  \* the pass was told to stop
    cancels,   \* a cancel that is still to be sent
    old,       \* the ending of an earlier pass is still on its way
    up, faults
vars == <<turn, msg, knows, answer, answers, stopping, cancels, old, up, faults>>

Init ==
    /\ turn = "queued" /\ msg = [m \in Messages |-> "unsent"]
    /\ knows = {} /\ answer = {} /\ answers = 0
    /\ stopping = FALSE /\ cancels = FALSE /\ old = FALSE
    /\ up = TRUE /\ faults = 0

Fault == faults < MaxFaults /\ faults' = faults + 1

In(state) == {m \in Messages : msg[m] = state}
Become(from, to) == [m \in Messages |-> IF msg[m] = from THEN to ELSE msg[m]]
Open == turn \in {"queued", "running"}

---------------------------------------------------------------------------
(* Messages *)

Send(m, interrupts) ==
    /\ up /\ msg[m] = "unsent"
    /\ msg' = [msg EXCEPT ![m] = IF ~Open THEN "refused" ELSE IF Mutation = "decided_before_lock" THEN "accepted" ELSE "waiting"]
    /\ LET stops == interrupts /\ turn = "running"
       IN  /\ stopping' = (stopping \/ (stops /\ Mutation # "late_cancel"))
           /\ cancels' = (cancels \/ (stops /\ Mutation = "late_cancel"))
    /\ UNCHANGED <<turn, knows, answer, answers, old, up, faults>>

Store(m) ==
    /\ up /\ msg[m] = "accepted"
    /\ msg' = [msg EXCEPT ![m] = "waiting"]
    /\ UNCHANGED <<turn, knows, answer, answers, stopping, cancels, old, up, faults>>

CancelLater ==
    /\ up /\ cancels
    /\ cancels' = FALSE
    /\ stopping' = (stopping \/ turn = "running")
    /\ UNCHANGED <<turn, msg, knows, answer, answers, old, up, faults>>

---------------------------------------------------------------------------
(* The turn *)

(* The start of a pass takes along what waits. *)
Claim ==
    /\ up /\ turn = "queued"
    /\ turn' = "running" /\ stopping' = FALSE
    /\ msg' = Become("waiting", IF Mutation = "given_in_steps" THEN "taken" ELSE "asked")
    /\ knows' = In("asked") \cup (IF Mutation = "given_in_steps" THEN {} ELSE In("waiting"))
    /\ UNCHANGED <<answer, answers, cancels, old, up, faults>>

(* Only the server's memory knows of a message that was taken. *)
JoinLater ==
    /\ up /\ In("taken") # {}
    /\ msg' = Become("taken", "asked")
    /\ knows' = knows \cup In("taken")
    /\ UNCHANGED <<turn, answer, answers, stopping, cancels, old, up, faults>>

(* A pass ended: with an answer, or because it was told to stop. *)
Ends ==
    IF In("waiting") # {} /\ Mutation # "answer_counts"
    THEN turn' = "queued" /\ UNCHANGED <<answer, answers>>
    ELSE IF stopping
    THEN turn' = "cancelled" /\ UNCHANGED <<answer, answers>>
    ELSE turn' = "answered" /\ answer' = knows /\ answers' = answers + 1

Complete(repeated) ==
    /\ up /\ turn = "running" /\ In("taken") = {}
    /\ IF repeated THEN Fault /\ old' = TRUE ELSE UNCHANGED <<faults, old>>
    /\ Ends
    /\ UNCHANGED <<msg, knows, stopping, cancels, up>>

(* An answer that was written before the pass that runs now started. *)
OldEnding ==
    /\ up /\ old
    /\ old' = FALSE
    /\ IF Mutation = "no_pass_fence" /\ turn = "running"
       THEN turn' = "answered" /\ answer' = {} /\ answers' = answers + 1
       ELSE UNCHANGED <<turn, answer, answers>>
    /\ UNCHANGED <<msg, knows, stopping, cancels, up, faults>>

(* What it had not read becomes part of its question, which the next try gets. *)
Broken == turn' = "broken" /\ msg' = Become("waiting", "asked")

BreaksOff ==
    /\ up /\ turn = "running" /\ Fault
    /\ Broken
    /\ UNCHANGED <<knows, answer, answers, stopping, cancels, old, up>>

TryAgain ==
    /\ up /\ turn = "broken"
    /\ turn' = "queued"
    /\ msg' = IF Mutation = "next_try_forgets" THEN Become("asked", "lost") ELSE msg
    /\ UNCHANGED <<knows, answer, answers, stopping, cancels, old, up, faults>>

Crash ==
    /\ up /\ Fault
    /\ up' = FALSE /\ cancels' = FALSE
    /\ msg' = Become("taken", "lost")
    /\ UNCHANGED <<turn, knows, answer, answers, stopping, old>>

(* A server that starts ends the turn that was cut off. *)
Boot ==
    /\ ~up /\ up' = TRUE
    /\ IF turn = "running" THEN Broken ELSE UNCHANGED <<turn, msg>>
    /\ UNCHANGED <<knows, answer, answers, stopping, cancels, old, faults>>

Next ==
    \/ \E m \in Messages : Send(m, TRUE) \/ Send(m, FALSE) \/ Store(m)
    \/ CancelLater \/ Claim \/ JoinLater \/ Complete(TRUE) \/ Complete(FALSE) \/ OldEnding
    \/ BreaksOff \/ TryAgain \/ Crash \/ Boot

Spec ==
    /\ Init /\ [][Next]_vars
    /\ \A m \in Messages : WF_vars(Store(m))
    /\ WF_vars(CancelLater) /\ WF_vars(Claim) /\ WF_vars(JoinLater) /\ WF_vars(Complete(FALSE))
    /\ WF_vars(TryAgain) /\ WF_vars(Boot)
SafetySpec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* The rules *)

TypeOK ==
    /\ turn \in {"queued", "running", "broken", "answered", "cancelled"}
    /\ msg \in [Messages -> {"unsent", "accepted", "waiting", "taken", "asked", "refused", "lost"}]
    /\ knows \subseteq Messages /\ answer \subseteq Messages
    /\ answers \in 0..2

(* The answer that counts took every message into account that was not refused. *)
TheAnswerHadEveryMessage == turn = "answered" => {m \in Messages : msg[m] \notin {"unsent", "refused"}} \subseteq answer

(* However many passes and tries, one answer is used. *)
OneAnswer == answers <= 1

(* A message may stop a pass. It never ends the turn without an answer. *)
AMessageEndsNoTurn == turn # "cancelled"

(* Whatever crashes or breaks off, who sent a message gets an answer that had it, or is told no. *)
EveryMessageIsRead == \A m \in Messages : (msg[m] \in {"accepted", "waiting", "taken", "asked"}) ~> (turn = "answered" /\ m \in answer)

(* Must be reachable: a message in a second pass, after an interruption, in a try after one that broke off. *)
NeverReadAfterAll == ~ (turn = "answered" /\ faults > 0 /\ answer = Messages)
===========================================================================
