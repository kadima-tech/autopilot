------------------------- MODULE DelegationReport -------------------------
(***************************************************************************)
(* Work that somebody hands to an agent, and the report that comes back:   *)
(* the delegation is stored before or with its first run, every stretch of *)
(* work (an episode) ends in one report, and that report and its line in   *)
(* the chat are written in the transaction that records the ending.        *)
(*                                                                         *)
(* A run can move or be recovered (another lease), can hand its work on to *)
(* a next run, can stall and be resumed (the next episode), and the        *)
(* control plane can crash at any step, which empties its memory.          *)
(*                                                                         *)
(* Mutation puts back one thing the code did before, or one easy mistake,  *)
(* so that every rule is shown to be able to fail (check.sh, README.md).   *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS Delegations, MaxEpisodes, MaxFaults, Mutation

Mutations == {"none",
              "nobody_told",         \* a run's end writes no report
              "report_after_end",    \* the report is a later step, known to the server's memory only
              "stalled_not_an_end",  \* a parked run is not reported
              "link_after_start",    \* the run starts first, who asked for it is stored later
              "no_request_key",      \* a repeated request starts another run
              "no_report_key",       \* an ending that is sent again is reported again
              "no_fence",            \* the previous lease of a moved run may still end it
              "any_run_ends",        \* the ending of a run that handed its work on counts
              "owed_is_ended",       \* a restart reports work as stopped whose next start it repeats
              "owed_not_settled",    \* the next run starts, and what says that it is owed stays
              "handed_on_is_ended",  \* a run that hands its work on reports, and so does the next
              "no_recovery"}         \* a restart forgets the work that waited for its next run
ASSUME Mutation \in Mutations

Keys == Delegations \X (1..MaxEpisodes)

VARIABLES
    call,      \* d -> the request: "none" / "sent" / "answered"
    live,      \* d -> how many runs work on it now
    work,      \* d -> "none" / "waiting" for a run / "owed", so stored that a run must start / "working" / "stalled" / "done"
    episode,   \* d -> which stretch of work it is in; a resume starts the next
    stale,     \* d -> an ending that is still on its way: "none" / of an old "lease" / of an old "run"
    linked,    \* delegations whose return address is stored
    ended,     \* keys <<d, episode>> whose work stopped
    chat,      \* key -> how often its report reached the delegator
    \* the control plane, and its memory, which is gone after a crash
    up, starting, toLink, toReport,
    faults

db   == <<call, live, work, episode, stale, linked, ended, chat>>
mem  == <<starting, toLink, toReport>>
vars == <<db, mem, up, faults>>

Init ==
    /\ call = [d \in Delegations |-> "none"]
    /\ live = [d \in Delegations |-> 0]
    /\ work = [d \in Delegations |-> "none"]
    /\ episode = [d \in Delegations |-> 1]
    /\ stale = [d \in Delegations |-> "none"]
    /\ linked = {} /\ ended = {}
    /\ chat = [k \in Keys |-> 0]
    /\ up = TRUE /\ starting = {} /\ toLink = {} /\ toReport = {}
    /\ faults = 0

Fault == faults < MaxFaults /\ faults' = faults + 1

---------------------------------------------------------------------------
(* Delegating *)

Ask(d) ==
    /\ call[d] = "none"
    /\ call' = [call EXCEPT ![d] = "sent"]
    /\ UNCHANGED <<live, work, episode, stale, linked, ended, chat, mem, up, faults>>

(* The request reaches the server, which stores the delegation and knows   *)
(* that it must start a run. `lost`: the answer does not arrive, so the    *)
(* request is sent again.                                                  *)
Create(d, lost) ==
    /\ up /\ call[d] = "sent"
    /\ IF lost THEN Fault /\ UNCHANGED call
               ELSE call' = [call EXCEPT ![d] = "answered"] /\ UNCHANGED faults
    /\ IF work[d] = "none" \/ (Mutation = "no_request_key" /\ work[d] = "working" /\ live[d] < 2)
       THEN /\ work' = [work EXCEPT ![d] = IF @ = "none" THEN "waiting" ELSE @]
            /\ starting' = starting \cup {d}
            /\ IF Mutation = "link_after_start"
               THEN toLink' = toLink \cup {d} /\ UNCHANGED linked
               ELSE linked' = linked \cup {d} /\ UNCHANGED toLink
       ELSE UNCHANGED <<work, starting, linked, toLink>>
    /\ UNCHANGED <<live, episode, stale, ended, chat, toReport, up>>

Link(d) ==
    /\ d \in toLink /\ live[d] > 0
    /\ toLink' = toLink \ {d}
    /\ linked' = linked \cup {d}
    /\ UNCHANGED <<call, live, work, episode, stale, ended, chat, starting, toReport, up, faults>>

(* The start of the first run, or of the one that takes over. *)
Start(d) ==
    /\ d \in starting
    /\ starting' = starting \ {d}
    /\ live' = [live EXCEPT ![d] = @ + 1]
    /\ work' = [work EXCEPT ![d] = IF @ = "owed" /\ Mutation = "owed_not_settled" THEN @ ELSE "working"]
    /\ UNCHANGED <<call, episode, stale, linked, ended, chat, toLink, toReport, up, faults>>

---------------------------------------------------------------------------
(* Ending *)

(* What the transaction that records an ending writes besides it. *)
Report(d, how) ==
    LET k == <<d, episode[d]>>
        told == /\ d \in linked
                /\ Mutation # "nobody_told"
                /\ ~(Mutation = "stalled_not_an_end" /\ how = "stalled")
                /\ k \notin ended \/ Mutation = "no_report_key"
    IN  /\ ended' = ended \cup {k}
        /\ IF told /\ Mutation = "report_after_end"
           THEN toReport' = toReport \cup {k} /\ UNCHANGED chat
           ELSE /\ chat' = [chat EXCEPT ![k] = IF told /\ @ < 2 THEN @ + 1 ELSE @]
                /\ UNCHANGED toReport

End(d, how) ==
    /\ up /\ work[d] = "working"
    /\ work' = [work EXCEPT ![d] = how]
    /\ live' = [live EXCEPT ![d] = 0]
    /\ Report(d, how)
    /\ UNCHANGED <<call, episode, stale, linked, starting, toLink, up, faults>>

ReportLater(k) ==
    /\ k \in toReport
    /\ toReport' = toReport \ {k}
    /\ chat' = [chat EXCEPT ![k] = @ + 1]
    /\ UNCHANGED <<call, live, work, episode, stale, linked, ended, starting, toLink, up, faults>>

(* The worker did not hear that its ending arrived, and sends it again. *)
EndAgain(d) ==
    /\ up /\ work[d] \in {"stalled", "done"}
    /\ Fault
    /\ Report(d, work[d])
    /\ UNCHANGED <<call, live, work, episode, stale, linked, starting, toLink, up>>

(* A switch or a recovery: another lease carries on with the same run.     *)
(* What the old one still had to say may arrive later.                     *)
Move(d) ==
    /\ up /\ work[d] = "working"
    /\ Fault
    /\ stale' = [stale EXCEPT ![d] = "lease"]
    /\ UNCHANGED <<call, live, work, episode, linked, ended, chat, mem, up>>

(* The run ends and its work goes on in a next one: another repository, a  *)
(* fix after an investigation, a steer. That is not the end of the work.   *)
(* `stored`: the ending says that the next start is owed. A steer does not, *)
(* because the message to go on with is what starts the next run.          *)
HandOn(d, stored) ==
    /\ up /\ work[d] = "working"
    /\ Fault
    /\ work' = [work EXCEPT ![d] = IF stored THEN "owed" ELSE "waiting"]
    /\ live' = [live EXCEPT ![d] = 0]
    /\ starting' = starting \cup {d}
    /\ stale' = [stale EXCEPT ![d] = "run"]
    /\ IF Mutation = "handed_on_is_ended" THEN Report(d, "done") ELSE UNCHANGED <<ended, chat, toReport>>
    /\ UNCHANGED <<call, episode, linked, toLink, up>>

(* The next run cannot start: a person is asked, and the delegator told.   *)
CannotStart(d) ==
    /\ up /\ d \in starting /\ work[d] = "owed"
    /\ starting' = starting \ {d}
    /\ work' = [work EXCEPT ![d] = "stalled"]
    /\ Report(d, "stalled")
    /\ UNCHANGED <<call, live, episode, stale, linked, toLink, up, faults>>

StaleEnd(d) ==
    /\ up /\ stale[d] # "none"
    /\ stale' = [stale EXCEPT ![d] = "none"]
    /\ IF \/ Mutation = "no_fence" /\ stale[d] = "lease"
          \/ Mutation = "any_run_ends" /\ stale[d] = "run"
       THEN Report(d, "done")
       ELSE UNCHANGED <<ended, chat, toReport>>
    /\ UNCHANGED <<call, live, work, episode, linked, starting, toLink, up, faults>>

(* A person answers what it was stuck on, or starts it again. *)
Resume(d) ==
    /\ up /\ work[d] = "stalled"
    /\ episode[d] < MaxEpisodes
    /\ work' = [work EXCEPT ![d] = "working"]
    /\ live' = [live EXCEPT ![d] = 1]
    /\ episode' = [episode EXCEPT ![d] = @ + 1]
    /\ UNCHANGED <<call, stale, linked, ended, chat, mem, up, faults>>

---------------------------------------------------------------------------
(* Crashing *)

Crash ==
    /\ up /\ Fault
    /\ up' = FALSE
    /\ starting' = {} /\ toLink' = {} /\ toReport' = {}
    /\ UNCHANGED db

(* Before it serves anything, a server that starts ends the work that      *)
(* waited for a run nobody will start now, and starts what is still owed.  *)
Boot ==
    LET ends == IF Mutation = "owed_is_ended" THEN {"waiting", "owed"} ELSE {"waiting"}
        lost == IF Mutation = "no_recovery" THEN {} ELSE {d \in Delegations : work[d] \in ends}
    IN  /\ ~up
        /\ up' = TRUE
        /\ starting' = {d \in Delegations : work[d] = "owed"}
        /\ work' = [d \in Delegations |-> IF d \in lost THEN "stalled" ELSE work[d]]
        /\ ended' = ended \cup {<<d, episode[d]>> : d \in lost}
        /\ chat' = [k \in Keys |-> IF k[1] \in lost /\ k[2] = episode[k[1]] /\ k[1] \in linked THEN chat[k] + 1 ELSE chat[k]]
        /\ UNCHANGED <<call, live, episode, stale, linked, toLink, toReport, faults>>

Next ==
    \/ \E d \in Delegations :
          \/ Ask(d) \/ Create(d, TRUE) \/ Create(d, FALSE) \/ Link(d) \/ Start(d)
          \/ End(d, "done") \/ End(d, "stalled") \/ EndAgain(d)
          \/ Move(d) \/ HandOn(d, TRUE) \/ HandOn(d, FALSE) \/ CannotStart(d) \/ StaleEnd(d) \/ Resume(d)
    \/ \E k \in Keys : ReportLater(k)
    \/ Crash \/ Boot

(* The platform's own steps are fair, and a run ends at some point. That   *)
(* somebody asks, or resumes stalled work, is not promised.                *)
Spec ==
    /\ Init /\ [][Next]_vars
    /\ \A d \in Delegations :
          /\ WF_vars(Create(d, FALSE)) /\ WF_vars(Link(d)) /\ WF_vars(Start(d))
          /\ WF_vars(End(d, "done") \/ End(d, "stalled"))
    /\ \A k \in Keys : WF_vars(ReportLater(k))
    /\ WF_vars(Boot)
SafetySpec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* The rules *)

TypeOK ==
    /\ call \in [Delegations -> {"none", "sent", "answered"}]
    /\ live \in [Delegations -> 0..2]
    /\ work \in [Delegations -> {"none", "waiting", "owed", "working", "stalled", "done"}]
    /\ stale \in [Delegations -> {"none", "lease", "run"}]
    /\ ended \subseteq Keys /\ toReport \subseteq Keys
    /\ chat \in [Keys -> 0..2]

(* One request has one run at a time, however often it is sent. *)
OneRunAtATime == \A d \in Delegations : live[d] <= 1

(* Work that runs for someone knows for whom, from its first moment. *)
EveryRunHasAReturnAddress == \A d \in Delegations : live[d] > 0 => d \in linked

(* From the moment the work stops, its delegator has the report. *)
EveryEndIsReported == \A k \in ended : chat[k] > 0

AtMostOneReport == \A k \in Keys : chat[k] <= 1

(* A report says that the work stopped, so the work has stopped. *)
ReportMeansStopped ==
    \A d \in Delegations : (<<d, episode[d]>> \in ended) => work[d] \in {"stalled", "done"}

(* Whatever crashes, what was asked for comes back, *)
EveryDelegationComesBack == \A d \in Delegations : (call[d] = "sent") ~> (\E e \in 1..MaxEpisodes : chat[<<d, e>>] > 0)

(* and so does every later stretch of it. *)
EveryEpisodeIsReported ==
    \A k \in Keys : (episode[k[1]] = k[2] /\ work[k[1]] \in {"waiting", "owed", "working"}) ~> (chat[k] > 0)

(* Must be reachable: stalled, resumed, finished, and reported both times. *)
NeverReportsBothEpisodes == ~ \E d \in Delegations : work[d] = "done" /\ \A e \in 1..MaxEpisodes : chat[<<d, e>>] > 0
===========================================================================
