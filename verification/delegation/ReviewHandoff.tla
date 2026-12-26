-------------------------- MODULE ReviewHandoff --------------------------
(***************************************************************************)
(* Delegated work whose change goes to a review agent. When the engineer's *)
(* run ends, the transaction that records it hands the work to review      *)
(* instead of reporting it. The change is opened, a review turn judges it, *)
(* and its verdict is applied: requested changes go back to the engineer   *)
(* for the next round, and an approval, the last round or a change that    *)
(* needs a person ends the work with one report. A high-risk change gets   *)
(* the same rounds, but its approval is a person's to give. What the PM    *)
(* does with that report is in DelegationReport.tla.                       *)
(*                                                                         *)
(* After the report the change waits for a person, who approves the        *)
(* commits they read or sends it back with comments. Either is a new       *)
(* episode, and after a return the rounds start over.                      *)
(*                                                                         *)
(* Every step is a row first and a task of the server's memory second. A   *)
(* crash empties the memory, and the sweep takes up what no task is on. A  *)
(* review turn can break off or get nowhere, and a person can write to the *)
(* engineer or merge the change in the middle.                             *)
(*                                                                         *)
(* Mutation is one easy mistake, or one thing the code did before.         *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS MaxRounds, MaxAttempts, MaxEpisodes, MaxFaults, Mutation

Mutations == {"none",
              "done_before_review",      \* the run's end is reported although the change goes to review
              "handoff_in_memory",       \* the run ends first, that a review follows is known to a task only
              "report_after_verdict",    \* the verdict ends the work, the report is a later step
              "changes_are_reported",    \* every request for changes is a report
              "recovery_stalls_review",  \* a restart takes work in review for work that never got its run
              "cleanup_stalls_review",   \* so does the check that settles a ticket with nothing running
              "no_sweep",                \* a step whose task is gone is not taken up again
              "sweep_beside",            \* the sweep also takes up a step a task is on
              "review_queued_twice",     \* a review is queued without looking for one that has the change
              "review_beside_engineer",  \* a change that is opened late is reviewed while the engineer goes on
              "return_in_steps",         \* the engineer starts first, that the comments are sent is stored later
              "no_review_deadline",      \* a review that gets nowhere is never ended
              "silent_breakdown",        \* the last try breaks off and nobody is told
              "old_verdict_counts",      \* the verdict of a review that was replaced is applied
              "approval_is_enough",      \* the agent's approval of a high-risk change ends as approved
              "approved_unread",         \* a person's approval also counts for commits that came after they read it
              "decided_after_the_report", \* what a person decides belongs to the episode that was reported
              "person_return_in_memory", \* that a person's comments go to the engineer is known to a task only
              "person_return_is_a_round", \* a person's return counts as one more round of the review agent
              "rounds_in_memory",        \* the round is not stored, so a restart counts from one again
              "no_round_limit"}          \* a review may always send the work back
ASSUME Mutation \in Mutations

Steps == {"open", "apply", "return"}
Open == {"opening", "reviewing", "returning"}
Over == {"approved", "out_of_rounds", "needs_person", "settled"}
Episodes == 1..MaxEpisodes

VARIABLES
    engineer,  \* "working" / "idle"
    stage,     \* of the newest handoff: "none", one of Open, "returned", "superseded" or one of Over
    round,     \* of that handoff
    turn,      \* its review turn: "none" / "running" / "judged" / "broken"
    verdict,   \* what the turn said: "none" / "approve" / "changes" / "person"
    attempts,  \* how often this round's review was started
    late,      \* a review that was replaced may still send its verdict
    highRisk,  \* a person has the last word: the change is high risk, or nobody ran the app
    person,    \* what a person decided about this handoff: "none" / "approved" / "returned"
    unread,    \* the change has commits that the person who decides did not read
    episode,
    reports,   \* e -> how many reports it got
    said,      \* e -> the outcome of its report
    \* the control plane, and its memory
    up, tasks, toReport,
    faults,
    \* what happened, for the rules only
    reviewers, \* review turns queued for this handoff that nobody ended
    returns,   \* times the review sent this episode back to the engineer
    sent,      \* times this round's comments reached the engineer
    blind      \* a person's approval counted for commits they did not read

work   == <<engineer, stage, round, turn, verdict, attempts, late, highRisk, episode>>
told   == <<reports, said>>
ghosts == <<reviewers, returns, sent>>
human  == <<person, unread, blind>>
mem    == <<tasks, toReport>>
vars   == <<work, told, up, mem, faults, ghosts, human>>

NoTasks == [s \in Steps |-> 0]

Init ==
    /\ engineer = "working" /\ stage = "none" /\ round = 0
    /\ turn = "none" /\ verdict = "none" /\ attempts = 0 /\ late = FALSE /\ highRisk \in BOOLEAN
    /\ episode = 1 /\ reports = [e \in Episodes |-> 0] /\ said = [e \in Episodes |-> "none"]
    /\ up = TRUE /\ tasks = NoTasks /\ toReport = "none" /\ faults = 0
    /\ reviewers = 0 /\ returns = 0 /\ sent = 0
    /\ person = "none" /\ unread = FALSE /\ blind = FALSE

Fault == faults < MaxFaults /\ faults' = faults + 1

(* Part of the transaction that ends the work. *)
Report(how) ==
    /\ reports' = [reports EXCEPT ![episode] = IF @ < 2 THEN @ + 1 ELSE @]
    /\ said' = [said EXCEPT ![episode] = how]

(* The verdict's transaction. *)
EndReview(how) ==
    /\ stage' = how
    /\ IF Mutation = "report_after_verdict"
       THEN toReport' = how /\ UNCHANGED told
       ELSE Report(how) /\ UNCHANGED toReport

ReportLater ==
    /\ up /\ toReport # "none"
    /\ Report(toReport) /\ toReport' = "none"
    /\ UNCHANGED <<work, up, tasks, faults, ghosts, human>>

---------------------------------------------------------------------------
(* The engineer *)

(* After requested changes comes the next round. A round that other work   *)
(* cut short is held again, and a person's comments start the count again. *)
NextRound == CASE stage = "returned" /\ person = "returned" /\ Mutation # "person_return_is_a_round" -> 1
               [] stage = "returned" -> IF round <= MaxRounds THEN round + 1 ELSE round
               [] stage = "superseded" -> round
               [] OTHER -> 1

Finish ==
    /\ up /\ engineer = "working"
    /\ engineer' = "idle"
    /\ stage' = IF Mutation = "handoff_in_memory" THEN "none" ELSE "opening"
    /\ round' = NextRound
    /\ turn' = "none" /\ verdict' = "none" /\ attempts' = 0
    /\ tasks' = [tasks EXCEPT !["open"] = 1]
    /\ reviewers' = 0 /\ sent' = 0
    /\ person' = "none" /\ unread' = FALSE /\ UNCHANGED blind
    /\ IF Mutation = "done_before_review" THEN Report("done") ELSE UNCHANGED told
    /\ UNCHANGED <<highRisk, late, episode, up, toReport, faults, returns>>

(* The run fails, or gets nowhere until its deadline. *)
RunEnds ==
    /\ up /\ engineer = "working"
    /\ engineer' = "idle" /\ stage' = "settled"
    /\ Report("stalled")
    /\ UNCHANGED <<highRisk, round, turn, verdict, attempts, late, episode, up, mem, faults, ghosts, human>>

(* A person writes to the engineer. The review that runs is about work     *)
(* that is not the newest any more, and is stopped.                        *)
PersonWrites ==
    /\ up /\ engineer = "idle" /\ stage \in Open
    /\ Fault
    /\ engineer' = "working"
    /\ stage' = IF stage = "returning" THEN "returned" ELSE "superseded"
    /\ late' = (late \/ turn = "running")
    /\ UNCHANGED <<highRisk, round, turn, verdict, attempts, episode, told, up, mem, ghosts, human>>

(* A person merges the change or archives the work. *)
PersonSettles ==
    /\ up /\ stage \in Open
    /\ Fault
    /\ EndReview("settled")
    /\ late' = (late \/ turn = "running")
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, episode, up, tasks, ghosts, human>>

(* A person has the work go on after its report. *)
Resume ==
    /\ up /\ engineer = "idle" /\ stage \in Over /\ toReport = "none"
    /\ episode < MaxEpisodes
    /\ episode' = episode + 1
    /\ engineer' = "working" /\ stage' = "none" /\ returns' = 0
    /\ person' = "none" /\ UNCHANGED <<unread, blind>>
    /\ UNCHANGED <<highRisk, round, turn, verdict, attempts, late, told, up, mem, faults, reviewers, sent>>

---------------------------------------------------------------------------
(* The person's decision *)

AwaitsAPerson == stage \in {"approved", "out_of_rounds", "needs_person"} /\ engineer = "idle" /\ toReport = "none"

(* Somebody pushes to the branch; and the person reads what is there now. *)
Push ==
    /\ AwaitsAPerson /\ ~unread
    /\ Fault
    /\ unread' = TRUE
    /\ UNCHANGED <<work, told, up, mem, ghosts, person, blind>>

Reads ==
    /\ AwaitsAPerson /\ unread
    /\ unread' = FALSE
    /\ UNCHANGED <<work, told, up, mem, faults, ghosts, person, blind>>

(* The approval, the new episode and its report are one transaction. Work  *)
(* that was reported as approved is approved again without a report.       *)
PersonApproves ==
    /\ up /\ AwaitsAPerson
    /\ ~unread \/ Mutation = "approved_unread"
    /\ blind' = (blind \/ unread)
    /\ stage' = "approved" /\ person' = "approved"
    /\ IF stage = "approved" THEN UNCHANGED <<episode, told>>
       ELSE IF Mutation = "decided_after_the_report" THEN Report("approved") /\ UNCHANGED episode
       ELSE /\ episode < MaxEpisodes /\ episode' = episode + 1
            /\ reports' = [reports EXCEPT ![episode + 1] = 1]
            /\ said' = [said EXCEPT ![episode + 1] = "approved"]
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, late, up, mem, faults, ghosts, unread>>

(* So are the comments, the new episode and that they have to be sent.     *)
PersonReturns ==
    /\ up /\ AwaitsAPerson
    /\ IF Mutation = "decided_after_the_report" THEN UNCHANGED episode
       ELSE episode < MaxEpisodes /\ episode' = episode + 1
    /\ stage' = IF Mutation = "person_return_in_memory" THEN "none" ELSE "returning"
    /\ person' = "returned"
    /\ returns' = 0 /\ sent' = 0
    /\ tasks' = [tasks EXCEPT !["return"] = 1]
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, late, told, up, toReport, faults, reviewers, unread, blind>>

---------------------------------------------------------------------------
(* The steps of a handoff. A step is done by a task, and counts only while *)
(* the handoff is where the step starts from.                              *)

Due(s) == CASE s = "open" -> stage = "opening"
            [] s = "apply" -> stage = "reviewing" /\ turn \in {"judged", "broken"}
            [] s = "return" -> stage = "returning"

Sweep(s) ==
    /\ up /\ Due(s) /\ Mutation # "no_sweep"
    /\ tasks[s] = 0 \/ (Mutation = "sweep_beside" /\ tasks[s] = 1)
    /\ tasks' = [tasks EXCEPT ![s] = @ + 1]
    /\ UNCHANGED <<work, told, up, toReport, faults, ghosts, human>>

Done(s, next) == tasks' = [t \in Steps |-> IF t = s THEN tasks[s] - 1 ELSE IF t = next THEN 1 ELSE tasks[t]]

(* A step that fails, or that has nothing to do any more. *)
Dropped(s) ==
    /\ up /\ tasks[s] > 0
    /\ IF Due(s) \/ (s = "open" /\ Mutation = "handoff_in_memory") THEN Fault ELSE UNCHANGED faults
    /\ Done(s, "none")
    /\ UNCHANGED <<work, told, up, toReport, ghosts, human>>

(* The change request is opened, which queues the review and stores that   *)
(* it has the change, in one transaction.                                  *)
OpenChange ==
    /\ up /\ tasks["open"] > 0
    /\ \/ stage = "opening"
       \/ Mutation = "handoff_in_memory" /\ stage = "none" /\ engineer = "idle"
       \/ Mutation = "review_queued_twice" /\ stage = "reviewing" /\ turn = "running"
       \/ Mutation = "review_beside_engineer" /\ stage = "superseded"
    /\ stage' = "reviewing" /\ turn' = "running" /\ attempts' = 1
    /\ reviewers' = reviewers + 1
    /\ IF Mutation = "review_queued_twice" /\ stage = "opening"
       THEN UNCHANGED tasks ELSE Done("open", "none")
    /\ UNCHANGED <<highRisk, engineer, round, verdict, late, episode, told, up, toReport, faults, returns, sent, human>>

(* The forge refuses it. *)
CannotOpen ==
    /\ up /\ tasks["open"] > 0 /\ stage = "opening"
    /\ EndReview("needs_person")
    /\ Done("open", "none")
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, late, episode, up, faults, ghosts, human>>

(* The end of the turn is stored with what it said. *)
Judge(v) ==
    /\ up /\ stage = "reviewing" /\ turn = "running"
    /\ turn' = "judged" /\ verdict' = v /\ reviewers' = 0
    /\ tasks' = [tasks EXCEPT !["apply"] = 1]
    /\ UNCHANGED <<highRisk, engineer, stage, round, attempts, late, episode, told, up, toReport, faults, returns, sent, human>>

(* The harness fails, or the review does nothing new until its deadline. *)
Breaks ==
    /\ up /\ stage = "reviewing" /\ turn = "running"
    /\ turn' = "broken" /\ reviewers' = 0
    /\ tasks' = [tasks EXCEPT !["apply"] = 1]
    /\ UNCHANGED <<highRisk, engineer, stage, round, verdict, attempts, late, episode, told, up, toReport, faults, returns, sent, human>>
ReviewDeadline == Mutation # "no_review_deadline" /\ Breaks

Applying == up /\ tasks["apply"] > 0 /\ Due("apply")

TryAgain ==
    /\ Applying /\ turn = "broken" /\ attempts < MaxAttempts
    /\ turn' = "running" /\ attempts' = attempts + 1 /\ reviewers' = 1
    /\ Done("apply", "none")
    /\ UNCHANGED <<highRisk, engineer, stage, round, verdict, late, episode, told, up, toReport, faults, returns, sent, human>>

GiveUp ==
    /\ Applying /\ turn = "broken" /\ attempts = MaxAttempts
    /\ IF Mutation = "silent_breakdown" THEN stage' = "needs_person" /\ UNCHANGED <<told, toReport>>
                                        ELSE EndReview("needs_person")
    /\ Done("apply", "none")
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, late, episode, up, faults, ghosts, human>>

LastRound == round >= MaxRounds /\ Mutation # "no_round_limit"

ApplyEnd ==
    /\ Applying /\ turn = "judged" /\ (verdict # "changes" \/ LastRound)
    /\ EndReview(CASE verdict = "approve" -> IF highRisk /\ Mutation # "approval_is_enough" THEN "needs_person" ELSE "approved"
                   [] verdict = "person" -> "needs_person"
                   [] OTHER -> "out_of_rounds")
    /\ Done("apply", "none")
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, late, episode, up, faults, ghosts, human>>

ApplyChanges ==
    /\ Applying /\ turn = "judged" /\ verdict = "changes" /\ ~LastRound
    /\ stage' = "returning"
    /\ Done("apply", "return")
    /\ IF Mutation = "changes_are_reported" THEN Report("needs_person") ELSE UNCHANGED told
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, late, episode, up, toReport, faults, ghosts, human>>

(* The engineer's next run and "returned" are one transaction. *)
SendBack ==
    /\ up /\ tasks["return"] > 0
    /\ \/ stage = "returning"
       \/ Mutation = "person_return_in_memory" /\ stage = "none" /\ engineer = "idle"
       \/ (Mutation = "sweep_beside" /\ stage = "returned" /\ engineer = "working")
    /\ engineer' = "working"
    /\ sent' = IF sent < 2 THEN sent + 1 ELSE sent
    /\ returns' = IF engineer = "idle" /\ person # "returned" /\ returns <= MaxRounds THEN returns + 1 ELSE returns
    /\ IF Mutation = "return_in_steps" /\ engineer = "idle"
       THEN UNCHANGED <<stage, tasks>>
       ELSE stage' = "returned" /\ Done("return", "none")
    /\ UNCHANGED <<highRisk, round, turn, verdict, attempts, late, episode, told, up, toReport, faults, reviewers, human>>

(* The engineer cannot go on: a limit, a computer that is gone. *)
NotReturned ==
    /\ up /\ tasks["return"] > 0 /\ stage = "returning" /\ engineer = "idle"
    /\ EndReview("needs_person")
    /\ Done("return", "none")
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, late, episode, up, faults, ghosts, human>>

(* A verdict names its turn, and only the turn that has the change counts. *)
LateVerdict ==
    /\ up /\ late
    /\ late' = FALSE
    /\ IF Mutation = "old_verdict_counts" /\ stage \notin Over
       THEN EndReview("approved") ELSE UNCHANGED <<stage, told, toReport>>
    /\ UNCHANGED <<highRisk, engineer, round, turn, verdict, attempts, episode, up, tasks, faults, ghosts, human>>

---------------------------------------------------------------------------
(* The server *)

(* What ends work that waits for a run nobody will start. *)
StallsReview == stage \in Open /\ engineer = "idle"

Cleanup ==
    /\ up /\ Mutation = "cleanup_stalls_review" /\ StallsReview
    /\ Report("stalled")
    /\ UNCHANGED <<work, up, mem, faults, ghosts, human>>

Crash ==
    /\ up /\ Fault
    /\ up' = FALSE /\ tasks' = NoTasks /\ toReport' = "none"
    /\ round' = IF Mutation = "rounds_in_memory" /\ round > 0 THEN 1 ELSE round
    /\ UNCHANGED <<highRisk, engineer, stage, turn, verdict, attempts, late, episode, told, ghosts, human>>

(* The review that was cut off is over, and starts again as another turn. *)
Boot ==
    /\ ~up /\ up' = TRUE
    /\ LET cut == turn = "running" /\ stage = "reviewing"
       IN  /\ turn' = IF cut THEN "broken" ELSE turn
           /\ late' = (late \/ cut)
           /\ reviewers' = IF cut THEN 0 ELSE reviewers
    /\ IF Mutation = "recovery_stalls_review" /\ StallsReview THEN Report("stalled") ELSE UNCHANGED told
    /\ UNCHANGED <<highRisk, engineer, stage, round, verdict, attempts, episode, mem, faults, returns, sent, human>>

Next ==
    \/ Finish \/ RunEnds \/ PersonWrites \/ PersonSettles \/ Resume
    \/ Push \/ Reads \/ PersonApproves \/ PersonReturns
    \/ \E s \in Steps : Sweep(s) \/ Dropped(s)
    \/ OpenChange \/ CannotOpen \/ Breaks \/ TryAgain \/ GiveUp
    \/ \E v \in {"approve", "changes", "person"} : Judge(v)
    \/ ApplyEnd \/ ApplyChanges \/ SendBack \/ NotReturned \/ LateVerdict
    \/ ReportLater \/ Cleanup \/ Crash \/ Boot

(* The platform's steps are fair. That a run finishes or a review judges   *)
(* is not promised: only their deadlines end them for sure.                *)
Spec ==
    /\ Init /\ [][Next]_vars
    /\ WF_vars(RunEnds) /\ WF_vars(ReviewDeadline) /\ WF_vars(Boot) /\ WF_vars(ReportLater)
    /\ \A s \in Steps : WF_vars(Sweep(s))
    /\ WF_vars(OpenChange) /\ WF_vars(TryAgain) /\ WF_vars(GiveUp)
    /\ WF_vars(ApplyEnd) /\ WF_vars(ApplyChanges) /\ WF_vars(SendBack \/ NotReturned)
SafetySpec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* The rules *)

TypeOK ==
    /\ engineer \in {"working", "idle"}
    /\ stage \in {"none", "returned", "superseded"} \cup Open \cup Over
    /\ round \in 0..(MaxRounds + 1)
    /\ turn \in {"none", "running", "judged", "broken"}
    /\ verdict \in {"none", "approve", "changes", "person"}
    /\ attempts \in 0..MaxAttempts
    /\ highRisk \in BOOLEAN /\ person \in {"none", "approved", "returned"} /\ {unread, blind} \subseteq BOOLEAN
    /\ episode \in Episodes /\ reports \in [Episodes -> 0..2]
    /\ tasks \in [Steps -> 0..2]

(* The PM hears of a stretch of work once, *)
OneReportPerDelegation == \A e \in Episodes : reports[e] <= 1

(* not while an engineer or a reviewer has it, *)
NoReportBeforeTheVerdict == reports[episode] > 0 => stage \in Over /\ engineer = "idle"

(* and from the moment it is over. *)
TheVerdictIsReported == stage \in Over => reports[episode] > 0

(* Work in review has not stalled, whatever restarts or cleans up. *)
WorkInReviewIsNotStalled == said[episode] = "stalled" => stage \notin Open

RoundsAreBounded == round <= MaxRounds /\ returns < MaxRounds

OneReviewAtATime == reviewers <= 1

(* The engineer and the reviewer take turns. *)
NobodyWorksDuringAReview == stage \in Open => engineer = "idle"

CommentsReachTheEngineerOnce == sent <= 1

(* An approval is the newest review's or a person's, and no other work follows it. *)
ApprovalIsOfThisWork == said[episode] = "approved" => (verdict = "approve" \/ person = "approved") /\ stage = "approved"

(* The last word on a high-risk change is a person's. *)
HighRiskIsAPersonsToApprove == highRisk /\ said[episode] = "approved" => person = "approved"

(* A person approves the commits they read. *)
APersonApprovesWhatTheyRead == ~blind

(* Whatever breaks off or crashes, the work comes back. *)
EveryEpisodeIsReported == \A e \in Episodes : (episode = e) ~> (reports[e] > 0)

(* Must be reachable: sent back once and then approved; *)
NeverApprovedAfterRework == ~ (stage = "approved" /\ returns = 1 /\ faults = 0)

(* sent back once and then left to a person with the agent's approval; *)
NeverLeftToAPersonAfterRework == ~ (stage = "needs_person" /\ verdict = "approve" /\ highRisk /\ returns = 1 /\ faults = 0)

(* approved by a person after the last round, *)
NeverApprovedByAPerson == ~ (stage = "approved" /\ person = "approved" /\ verdict = "changes" /\ faults = 0)

(* sent back by a person after the last round; *)
NeverReturnedByAPerson == ~ (stage = "returned" /\ person = "returned" /\ engineer = "working" /\ round = MaxRounds /\ faults = 0)

(* and out of rounds after the last one, *)
NeverOutOfRounds == ~ (stage = "out_of_rounds" /\ returns = MaxRounds - 1)

(* a high-risk change like any other. *)
NeverOutOfRoundsAtHighRisk == ~ (stage = "out_of_rounds" /\ highRisk)
===========================================================================
