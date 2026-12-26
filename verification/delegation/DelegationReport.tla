------------------------- MODULE DelegationReport -------------------------
(***************************************************************************)
(* Work that somebody hands to an agent, and the report that comes back:   *)
(* the delegation is stored before or with its first run, every stretch of *)
(* work (an episode) ends in one report, and that report and its line in   *)
(* the chat are written in the transaction that records the ending. The    *)
(* project manager (PM) who handed it over is then given a turn, for as    *)
(* long as there is a report that no completed turn had.                   *)
(*                                                                         *)
(* While the work goes on, or after it, the agent or the user can send     *)
(* updates about it. An update is stored with its line in the chat, wakes  *)
(* the PM like a report and ends nothing.                                  *)
(*                                                                         *)
(* A run can move or be recovered (another lease), can hand its work on to *)
(* a next run, can pause until an account's limit resets, can stall and be *)
(* resumed (the next episode), and can work on without getting anywhere. A *)
(* turn can fail or be stopped by the user. The control plane can crash at *)
(* any step, which empties its memory and ends the turn that was running.  *)
(*                                                                         *)
(* Mutation puts back one thing the code did before, or one easy mistake,  *)
(* so that every rule is shown to be able to fail (check.sh, README.md).   *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS Delegations, Updates, MaxEpisodes, MaxFaults, Mutation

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
              "no_recovery",         \* a restart forgets the work that waited for its next run
              "no_deadline",         \* a run that gets nowhere is never ended
              "paused_forever",      \* nothing continues a paused run
              "pause_is_ended",      \* a run that will continue by itself reports that it stopped
              "no_wake",             \* a report lands in the chat but starts no turn
              "wake_in_memory",      \* the wake is a signal, not derived from what is unhandled
              "handled_at_start",    \* a report is ticked off when a turn starts with it
              "stop_ticks_off",      \* a report is ticked off when the user stops its turn
              "reused_wake_key",     \* the next episode wakes with the request key of the last one
              "update_ends",         \* an update counts as the end of the work
              "no_update_key",       \* an update that is sent again is another one
              "update_only_shown",   \* an update lands in the chat but starts no turn
              "update_ends_with_work"} \* an update is news only for as long as its work goes on
ASSUME Mutation \in Mutations

Keys == Delegations \X (1..MaxEpisodes)
Items == Keys \cup Updates

VARIABLES
    call,      \* d -> the request: "none" / "sent" / "answered"
    live,      \* d -> how many runs work on it now
    work,      \* d -> "none" / "waiting" for a run / "owed", so stored that a run must start / "working" / "paused" / "stalled" / "done"
    episode,   \* d -> which stretch of work it is in; a resume starts the next
    stale,     \* d -> an ending that is still on its way: "none" / of an old "lease" / of an old "run"
    linked,    \* delegations whose return address is stored
    ended,     \* keys <<d, episode>> whose work stopped
    chat,      \* key -> how often its report reached the delegator
    about,     \* u -> the delegation an update is about, "none" before it is sent
    noted,     \* u -> how often it was stored and shown in the chat
    turn,      \* the PM's turn: "idle" / "queued" / "running"
    sees,      \* the reports and updates the running turn was given
    handled,   \* reports and updates that need no further turn
    had,       \* item -> how many completed turns had it
    held,      \* items in a turn the user stopped: they wait for a turn the user starts
    woken,     \* delegations a turn was started for
    \* the control plane, and its memory, which is gone after a crash
    up, starting, toLink, toReport, poke,
    faults

upd  == <<about, noted>>
pm   == <<turn, sees, handled, had, held, woken>>
db   == <<call, live, work, episode, stale, linked, ended, chat, upd, pm>>
mem  == <<starting, toLink, toReport, poke>>
vars == <<db, mem, up, faults>>

Init ==
    /\ call = [d \in Delegations |-> "none"]
    /\ live = [d \in Delegations |-> 0]
    /\ work = [d \in Delegations |-> "none"]
    /\ episode = [d \in Delegations |-> 1]
    /\ stale = [d \in Delegations |-> "none"]
    /\ linked = {} /\ ended = {}
    /\ chat = [k \in Keys |-> 0]
    /\ turn = "idle" /\ sees = {} /\ handled = {} /\ held = {} /\ woken = {}
    /\ had = [i \in Items |-> 0]
    /\ about = [u \in Updates |-> "none"] /\ noted = [u \in Updates |-> 0]
    /\ up = TRUE /\ starting = {} /\ toLink = {} /\ toReport = {} /\ poke = FALSE
    /\ faults = 0

Fault == faults < MaxFaults /\ faults' = faults + 1

---------------------------------------------------------------------------
(* Delegating *)

Ask(d) ==
    /\ call[d] = "none"
    /\ call' = [call EXCEPT ![d] = "sent"]
    /\ UNCHANGED <<live, work, episode, stale, linked, ended, chat, upd, pm, mem, up, faults>>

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
    /\ UNCHANGED <<live, episode, stale, ended, chat, upd, pm, toReport, poke, up>>

Link(d) ==
    /\ d \in toLink /\ live[d] > 0
    /\ toLink' = toLink \ {d}
    /\ linked' = linked \cup {d}
    /\ UNCHANGED <<call, live, work, episode, stale, ended, chat, upd, pm, starting, toReport, poke, up, faults>>

(* The start of the first run, or of the one that takes over. *)
Start(d) ==
    /\ d \in starting
    /\ starting' = starting \ {d}
    /\ live' = [live EXCEPT ![d] = @ + 1]
    /\ work' = [work EXCEPT ![d] = IF @ = "owed" /\ Mutation = "owed_not_settled" THEN @ ELSE "working"]
    /\ UNCHANGED <<call, episode, stale, linked, ended, chat, upd, pm, toLink, toReport, poke, up, faults>>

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
           THEN toReport' = toReport \cup {k} /\ UNCHANGED <<chat, poke>>
           ELSE /\ chat' = [chat EXCEPT ![k] = IF told /\ @ < 2 THEN @ + 1 ELSE @]
                /\ poke' = (poke \/ told)
                /\ UNCHANGED toReport

End(d, how) ==
    /\ up /\ work[d] = "working"
    /\ work' = [work EXCEPT ![d] = how]
    /\ live' = [live EXCEPT ![d] = 0]
    /\ Report(d, how)
    /\ UNCHANGED <<call, episode, stale, linked, upd, pm, starting, toLink, up, faults>>

(* A run that does nothing new for too long is parked. *)
Deadline(d) == Mutation # "no_deadline" /\ End(d, "stalled")

ReportLater(k) ==
    /\ k \in toReport
    /\ toReport' = toReport \ {k}
    /\ chat' = [chat EXCEPT ![k] = @ + 1]
    /\ poke' = TRUE
    /\ UNCHANGED <<call, live, work, episode, stale, linked, ended, upd, pm, starting, toLink, up, faults>>

(* The worker did not hear that its ending arrived, and sends it again. *)
EndAgain(d) ==
    /\ up /\ work[d] \in {"stalled", "done"}
    /\ Fault
    /\ Report(d, work[d])
    /\ UNCHANGED <<call, live, work, episode, stale, linked, upd, pm, starting, toLink, up>>

(* A switch or a recovery: another lease carries on with the same run.     *)
(* What the old one still had to say may arrive later.                     *)
Move(d) ==
    /\ up /\ work[d] = "working"
    /\ Fault
    /\ stale' = [stale EXCEPT ![d] = "lease"]
    /\ UNCHANGED <<call, live, work, episode, linked, ended, chat, upd, pm, mem, up>>

(* The run ends and its work goes on in a next one: another repository, a  *)
(* fix after an investigation, a steer. That is not the end of the work,   *)
(* and the next start is stored as owed with the ending. After a steer it   *)
(* is the message to go on with that says so (RunLeftovers.tla).           *)
HandOn(d) ==
    /\ up /\ work[d] = "working"
    /\ Fault
    /\ work' = [work EXCEPT ![d] = "owed"]
    /\ live' = [live EXCEPT ![d] = 0]
    /\ starting' = starting \cup {d}
    /\ stale' = [stale EXCEPT ![d] = "run"]
    /\ IF Mutation = "handed_on_is_ended" THEN Report(d, "done") ELSE UNCHANGED <<ended, chat, toReport, poke>>
    /\ UNCHANGED <<call, episode, linked, upd, pm, toLink, up>>

(* The account reached its limit, and when that resets is known. *)
Pause(d) ==
    /\ up /\ work[d] = "working"
    /\ Fault
    /\ work' = [work EXCEPT ![d] = "paused"]
    /\ live' = [live EXCEPT ![d] = 0]
    /\ IF Mutation = "pause_is_ended" THEN Report(d, "stalled") ELSE UNCHANGED <<ended, chat, toReport, poke>>
    /\ UNCHANGED <<call, episode, stale, linked, upd, pm, starting, toLink, up>>

(* The limit reset: the next run starts, or cannot and says so. *)
Continue(d) ==
    /\ up /\ work[d] = "paused" /\ Mutation # "paused_forever"
    /\ \/ /\ work' = [work EXCEPT ![d] = "working"]
          /\ live' = [live EXCEPT ![d] = 1]
          /\ UNCHANGED <<ended, chat, toReport, poke>>
       \/ /\ work' = [work EXCEPT ![d] = "stalled"]
          /\ Report(d, "stalled")
          /\ UNCHANGED live
    /\ UNCHANGED <<call, episode, stale, linked, upd, pm, starting, toLink, up, faults>>

(* The next run cannot start: a person is asked, and the delegator told.   *)
CannotStart(d) ==
    /\ up /\ d \in starting /\ work[d] = "owed"
    /\ starting' = starting \ {d}
    /\ work' = [work EXCEPT ![d] = "stalled"]
    /\ Report(d, "stalled")
    /\ UNCHANGED <<call, live, episode, stale, linked, upd, pm, toLink, up, faults>>

StaleEnd(d) ==
    /\ up /\ stale[d] # "none"
    /\ stale' = [stale EXCEPT ![d] = "none"]
    /\ IF \/ Mutation = "no_fence" /\ stale[d] = "lease"
          \/ Mutation = "any_run_ends" /\ stale[d] = "run"
       THEN Report(d, "done")
       ELSE UNCHANGED <<ended, chat, toReport, poke>>
    /\ UNCHANGED <<call, live, work, episode, linked, upd, pm, starting, toLink, up, faults>>

(* A person answers what it was stuck on, or starts it again. *)
Resume(d) ==
    /\ up /\ work[d] = "stalled"
    /\ episode[d] < MaxEpisodes
    /\ work' = [work EXCEPT ![d] = "working"]
    /\ live' = [live EXCEPT ![d] = 1]
    /\ episode' = [episode EXCEPT ![d] = @ + 1]
    /\ UNCHANGED <<call, stale, linked, ended, chat, upd, pm, mem, up, faults>>

---------------------------------------------------------------------------
(* Updates *)

(* The agent says how it goes, or the user adds something, also when the   *)
(* work stopped.                                                           *)
Update(u, d) ==
    /\ up /\ noted[u] = 0
    /\ work[d] # "none"
    /\ about' = [about EXCEPT ![u] = d]
    /\ noted' = [noted EXCEPT ![u] = 1]
    /\ IF Mutation = "update_ends"
       THEN Report(d, "done")
       ELSE poke' = TRUE /\ UNCHANGED <<ended, chat, toReport>>
    /\ UNCHANGED <<call, live, work, episode, stale, linked, pm, starting, toLink, up, faults>>

(* The answer did not arrive, so it is sent again. *)
UpdateAgain(u) ==
    /\ up /\ noted[u] = 1
    /\ Fault
    /\ noted' = [noted EXCEPT ![u] = IF Mutation = "no_update_key" THEN 2 ELSE @]
    /\ UNCHANGED <<call, live, work, episode, stale, linked, ended, chat, about, pm, mem, up>>

---------------------------------------------------------------------------
(* The PM's turns *)

work_vars == <<call, live, work, episode, stale, linked, ended, chat, upd>>

(* What the PM has not dealt with. Work that was resumed is under way      *)
(* again, so how it stopped before is no news.                             *)
NewReports == {k \in Keys : chat[k] > 0 /\ k \notin handled /\ k[2] = episode[k[1]]}

(* An update stays news, whatever became of the work since.                *)
NewUpdates == {u \in Updates : /\ noted[u] > 0 /\ u \notin handled
                               /\ Mutation = "update_ends_with_work" => work[about[u]] \notin {"stalled", "done"}}

News == NewReports \cup NewUpdates

Wake ==
    LET due == (IF Mutation = "update_only_shown" THEN NewReports ELSE News) \ held
    IN  /\ up /\ turn = "idle" /\ due # {}
        /\ Mutation # "no_wake"
        /\ Mutation = "wake_in_memory" => poke
        /\ Mutation = "reused_wake_key" => \E k \in due \cap Keys : k[1] \notin woken
        /\ turn' = "queued"
        /\ woken' = IF Mutation = "reused_wake_key" THEN woken \cup {k[1] : k \in due \cap Keys} ELSE woken
        /\ poke' = FALSE
        /\ UNCHANGED <<work_vars, sees, handled, had, held, starting, toLink, toReport, up, faults>>

(* The user writes to the PM, or not. *)
Message ==
    /\ up /\ turn = "idle" /\ held # {}
    /\ turn' = "queued"
    /\ UNCHANGED <<work_vars, sees, handled, had, held, woken, mem, up, faults>>

StartTurn ==
    /\ up /\ turn = "queued"
    /\ turn' = "running"
    /\ sees' = News
    /\ handled' = IF Mutation = "handled_at_start" THEN handled \cup News ELSE handled
    /\ UNCHANGED <<work_vars, had, held, woken, mem, up, faults>>

FinishTurn ==
    /\ up /\ turn = "running"
    /\ turn' = "idle" /\ sees' = {}
    /\ handled' = handled \cup sees
    /\ had' = [i \in Items |-> IF i \in sees THEN had[i] + 1 ELSE had[i]]
    /\ held' = held \ sees
    /\ UNCHANGED <<work_vars, woken, mem, up, faults>>

(* The harness fails, or its computer is gone and the turn expires. *)
TurnFails ==
    /\ up /\ turn = "running"
    /\ Fault
    /\ turn' = "idle" /\ sees' = {} /\ held' = held \ sees
    /\ UNCHANGED <<work_vars, handled, had, woken, mem, up>>

Stop ==
    /\ up /\ turn # "idle"
    /\ Fault
    /\ LET its == IF turn = "running" THEN sees ELSE News
       IN  /\ held' = held \cup its
           /\ handled' = IF Mutation = "stop_ticks_off" THEN handled \cup its ELSE handled
    /\ turn' = "idle" /\ sees' = {}
    /\ UNCHANGED <<work_vars, had, woken, mem, up>>

---------------------------------------------------------------------------
(* Crashing *)

Crash ==
    /\ up /\ Fault
    /\ up' = FALSE
    /\ starting' = {} /\ toLink' = {} /\ toReport' = {} /\ poke' = FALSE
    /\ UNCHANGED db

(* Before it serves anything, a server that starts ends the work that      *)
(* waited for a run nobody will start now, and the turn that was cut off,  *)
(* and starts what is still owed.                                          *)
Boot ==
    LET ends == IF Mutation = "owed_is_ended" THEN {"waiting", "owed"} ELSE {"waiting"}
        lost == IF Mutation = "no_recovery" THEN {} ELSE {d \in Delegations : work[d] \in ends}
    IN  /\ ~up
        /\ up' = TRUE
        /\ starting' = {d \in Delegations : work[d] = "owed"}
        /\ work' = [d \in Delegations |-> IF d \in lost THEN "stalled" ELSE work[d]]
        /\ ended' = ended \cup {<<d, episode[d]>> : d \in lost}
        /\ chat' = [k \in Keys |-> IF k[1] \in lost /\ k[2] = episode[k[1]] /\ k[1] \in linked THEN chat[k] + 1 ELSE chat[k]]
        /\ poke' = (lost # {})
        /\ turn' = IF turn = "running" THEN "idle" ELSE turn
        /\ sees' = {} /\ held' = held \ sees
        /\ UNCHANGED <<call, live, episode, stale, linked, upd, handled, had, woken, toLink, toReport, faults>>

Next ==
    \/ \E d \in Delegations :
          \/ Ask(d) \/ Create(d, TRUE) \/ Create(d, FALSE) \/ Link(d) \/ Start(d)
          \/ End(d, "done") \/ End(d, "stalled") \/ EndAgain(d)
          \/ Move(d) \/ HandOn(d) \/ CannotStart(d) \/ StaleEnd(d) \/ Resume(d)
          \/ Pause(d) \/ Continue(d)
    \/ \E u \in Updates : UpdateAgain(u) \/ \E d \in Delegations : Update(u, d)
    \/ \E k \in Keys : ReportLater(k)
    \/ Wake \/ Message \/ StartTurn \/ FinishTurn \/ TurnFails \/ Stop
    \/ Crash \/ Boot

(* The platform's own steps are fair, and so is a turn. That somebody asks *)
(* or resumes stalled work, or that a run ends by itself, is not promised: *)
(* only the deadline ends a run for sure.                                  *)
Spec ==
    /\ Init /\ [][Next]_vars
    /\ \A d \in Delegations :
          /\ WF_vars(Create(d, FALSE)) /\ WF_vars(Link(d)) /\ WF_vars(Start(d))
          /\ WF_vars(Deadline(d)) /\ WF_vars(Continue(d))
    /\ \A k \in Keys : WF_vars(ReportLater(k))
    /\ WF_vars(Wake) /\ WF_vars(StartTurn) /\ WF_vars(FinishTurn)
    /\ WF_vars(Boot)
SafetySpec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* The rules *)

TypeOK ==
    /\ call \in [Delegations -> {"none", "sent", "answered"}]
    /\ live \in [Delegations -> 0..2]
    /\ work \in [Delegations -> {"none", "waiting", "owed", "working", "paused", "stalled", "done"}]
    /\ stale \in [Delegations -> {"none", "lease", "run"}]
    /\ ended \subseteq Keys /\ toReport \subseteq Keys
    /\ chat \in [Keys -> 0..2]
    /\ turn \in {"idle", "queued", "running"}
    /\ noted \in [Updates -> 0..2]
    /\ sees \subseteq Items /\ handled \subseteq Items /\ held \subseteq Items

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
    \A k \in Keys : (episode[k[1]] = k[2] /\ work[k[1]] \in {"waiting", "owed", "working", "paused"}) ~> (chat[k] > 0)

(* Nothing is ticked off before a completed turn had it, *)
HandledMeansATurnHadIt == \A i \in handled : had[i] > 0

(* and nothing is handled twice. *)
HandledOnce == \A i \in Items : had[i] <= 1

(* Every ending gets a turn of the PM that completes, whatever crashed or   *)
(* failed in between, unless the work goes on or the user stopped the turn. *)
EveryEndIsHandled ==
    \A k \in Keys : (k \in ended) ~> (k \in handled \/ k \in held \/ episode[k[1]] > k[2])

(* An update is one update, however often it is sent, *)
UpdateOnce == \A u \in Updates : noted[u] <= 1

(* and it gets such a turn too, also when its work ends or goes on first. *)
EveryUpdateIsHandled == \A u \in Updates : (noted[u] > 0) ~> (u \in handled \/ u \in held)

(* Must be reachable: the PM handled an update while the work went on, and then its end. *)
NeverHandlesUpdateAndEnd ==
    ~ \E u \in Updates : /\ u \in handled /\ turn = "running" /\ sees # {} /\ u \notin sees
                          /\ \E k \in sees \cap Keys : k[1] = about[u] /\ work[k[1]] = "done"

(* Must be reachable: stalled, resumed, finished, and reported both times. *)
NeverReportsBothEpisodes == ~ \E d \in Delegations : work[d] = "done" /\ \A e \in 1..MaxEpisodes : chat[<<d, e>>] > 0

(* Must be reachable: the PM handled how it stalled, and how it finished. *)
NeverHandlesBothEpisodes == ~ \E d \in Delegations : work[d] = "done" /\ \A e \in 1..MaxEpisodes : had[<<d, e>>] > 0
===========================================================================
