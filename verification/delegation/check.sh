#!/bin/sh
# Check the delegation models with TLC (../tlc.sh runs and reports each check;
# README.md says what each one is).
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start DelegationReport "$@"
selected=$*
TLC_FLAGS="-deadlock ${TLC_FLAGS:-}"

# run_checks <checks> writes each line's configuration and checks it against $module.
# check | Mutation | rules (safety, live, or only: just the rule it must break) | size | faults | expected
run_checks() {
  OLDIFS=$IFS
  IFS='
'
  for check in $1; do
    IFS='|' read -r name mutation rules size faults expected <<CHECK
$check
CHECK
    IFS=$OLDIFS
    if tlc_wanted "$name" "$expected" $selected; then
      {
        echo "CONSTANTS"
        constants "$size"
        echo "    MaxFaults = $faults"
        echo "    Mutation = \"$mutation\""
        case $rules in
          live)
            echo "SPECIFICATION Spec"
            echo "PROPERTIES"
            [ "$expected" = pass ] && checked=$liveness || checked=$expected
            for rule in $checked; do echo "    $rule"; done ;;
          only)
            echo "SPECIFICATION SafetySpec"
            echo "INVARIANTS $expected" ;;
          *)
            echo "SPECIFICATION SafetySpec"
            echo "INVARIANTS"
            for rule in $safety; do echo "    $rule"; done ;;
        esac
      } >"$work/$name.cfg"
      tlc_check "$name" "$expected"
    fi
    IFS='
'
  done
  IFS=$OLDIFS
}

# The report and the turn it gives. The size is the delegations.
module=DelegationReport
constants() {
  echo "    Delegations = {${1%%;*}}"
  case $1 in *\;*) echo "    Updates = {${1#*;}}" ;; *) echo "    Updates = {}" ;; esac
  echo "    MaxEpisodes = 2"
}
safety='TypeOK OneRunAtATime EveryRunHasAReturnAddress EveryEndIsReported AtMostOneReport ReportMeansStopped HandledMeansATurnHadIt HandledOnce UpdateOnce'
liveness='EveryDelegationComesBack EveryEpisodeIsReported EveryEndIsHandled'

checks="
safety|none|safety|d1, d2|3|pass
liveness|none|live|d1, d2|2|pass
liveness-faults|none|live|d1|4|pass
reaches_both_episodes|none|only|d1|0|NeverReportsBothEpisodes
reaches_both_handled|none|only|d1|0|NeverHandlesBothEpisodes
nobody_told|nobody_told|only|d1|0|EveryEndIsReported
report_after_end|report_after_end|only|d1|0|EveryEndIsReported
report_after_end-crash|report_after_end|live|d1|1|EveryEpisodeIsReported
stalled_not_an_end|stalled_not_an_end|only|d1|0|EveryEndIsReported
link_after_start|link_after_start|only|d1|0|EveryRunHasAReturnAddress
link_after_start-crash|link_after_start|live|d1|1|EveryDelegationComesBack
no_request_key|no_request_key|only|d1|1|OneRunAtATime
no_report_key|no_report_key|only|d1|1|AtMostOneReport
no_fence|no_fence|only|d1|1|ReportMeansStopped
any_run_ends|any_run_ends|only|d1|1|ReportMeansStopped
owed_is_ended|owed_is_ended|only|d1|2|ReportMeansStopped
owed_not_settled|owed_not_settled|only|d1|2|OneRunAtATime
handed_on_is_ended|handed_on_is_ended|only|d1|1|ReportMeansStopped
no_recovery|no_recovery|live|d1|1|EveryDelegationComesBack
no_deadline|no_deadline|live|d1|0|EveryDelegationComesBack
paused_forever|paused_forever|live|d1|1|EveryDelegationComesBack
pause_is_ended|pause_is_ended|only|d1|1|ReportMeansStopped
no_wake|no_wake|live|d1|0|EveryEndIsHandled
wake_in_memory|wake_in_memory|live|d1|1|EveryEndIsHandled
handled_at_start|handled_at_start|only|d1|0|HandledMeansATurnHadIt
stop_ticks_off|stop_ticks_off|only|d1|1|HandledMeansATurnHadIt
reused_wake_key|reused_wake_key|live|d1|0|EveryEndIsHandled
"
run_checks "$checks"

liveness="$liveness EveryUpdateIsHandled"
checks="
updates-safety|none|safety|d1;u1, u2|3|pass
updates-liveness|none|live|d1;u1, u2|2|pass
updates-reaches_update_and_end|none|only|d1;u1|0|NeverHandlesUpdateAndEnd
update_ends|update_ends|only|d1;u1|0|ReportMeansStopped
no_update_key|no_update_key|only|d1;u1|1|UpdateOnce
update_only_shown|update_only_shown|live|d1;u1|0|EveryUpdateIsHandled
update_ends_with_work|update_ends_with_work|live|d1;u1|0|EveryUpdateIsHandled
updates-wake_in_memory|wake_in_memory|live|d1;u1|1|EveryUpdateIsHandled
"
run_checks "$checks"

# The review of delegated work. The size is the rounds, the tries of each and the episodes.
module=ReviewHandoff
constants() {
  echo "    MaxRounds = ${1%%,*}"
  rest=${1#*,}
  echo "    MaxAttempts = ${rest%%,*}"
  echo "    MaxEpisodes = ${rest#*,}"
}
safety='TypeOK OneReportPerDelegation NoReportBeforeTheVerdict TheVerdictIsReported WorkInReviewIsNotStalled RoundsAreBounded OneReviewAtATime NobodyWorksDuringAReview CommentsReachTheEngineerOnce ApprovalIsOfThisWork HighRiskIsAPersonsToApprove APersonApprovesWhatTheyRead'
liveness='EveryEpisodeIsReported'

checks="
review-safety|none|safety|3,3,3|5|pass
review-liveness|none|live|3,3,2|3|pass
review-reaches_approval_after_rework|none|only|3,3,1|0|NeverApprovedAfterRework
review-reaches_out_of_rounds|none|only|3,3,1|0|NeverOutOfRounds
review-reaches_person_after_rework|none|only|3,3,1|0|NeverLeftToAPersonAfterRework
review-reaches_out_of_rounds-high_risk|none|only|3,3,1|0|NeverOutOfRoundsAtHighRisk
review-reaches_a_persons_approval|none|only|3,3,2|0|NeverApprovedByAPerson
review-reaches_a_persons_return|none|only|3,3,2|0|NeverReturnedByAPerson
approved_unread|approved_unread|only|3,3,2|1|APersonApprovesWhatTheyRead
decided_after_the_report|decided_after_the_report|only|3,3,2|0|NoReportBeforeTheVerdict
approved_after_the_report|decided_after_the_report|only|3,3,2|0|OneReportPerDelegation
person_return_in_memory|person_return_in_memory|live|3,3,2|1|EveryEpisodeIsReported
person_return_is_a_round|person_return_is_a_round|only|3,3,2|0|RoundsAreBounded
approval_is_enough|approval_is_enough|only|3,3,1|0|HighRiskIsAPersonsToApprove
done_before_review|done_before_review|only|3,3,1|0|NoReportBeforeTheVerdict
handoff_in_memory|handoff_in_memory|live|3,3,1|1|EveryEpisodeIsReported
report_after_verdict|report_after_verdict|only|3,3,1|0|TheVerdictIsReported
report_after_verdict-crash|report_after_verdict|live|3,3,1|1|EveryEpisodeIsReported
changes_are_reported|changes_are_reported|only|3,3,1|0|NoReportBeforeTheVerdict
changes_are_reported-twice|changes_are_reported|only|3,3,1|0|OneReportPerDelegation
recovery_stalls_review|recovery_stalls_review|only|3,3,1|1|WorkInReviewIsNotStalled
recovery_stalls_review-twice|recovery_stalls_review|only|3,3,1|1|OneReportPerDelegation
cleanup_stalls_review|cleanup_stalls_review|only|3,3,1|0|WorkInReviewIsNotStalled
no_sweep|no_sweep|live|3,3,1|1|EveryEpisodeIsReported
sweep_beside|sweep_beside|only|3,3,1|0|CommentsReachTheEngineerOnce
review_queued_twice|review_queued_twice|only|3,3,1|0|OneReviewAtATime
review_beside_engineer|review_beside_engineer|only|3,3,1|1|NobodyWorksDuringAReview
return_in_steps|return_in_steps|only|3,3,1|1|CommentsReachTheEngineerOnce
no_review_deadline|no_review_deadline|live|3,3,1|0|EveryEpisodeIsReported
silent_breakdown|silent_breakdown|only|3,3,1|0|TheVerdictIsReported
old_verdict_counts|old_verdict_counts|only|3,3,1|1|NoReportBeforeTheVerdict
rounds_in_memory|rounds_in_memory|only|3,3,1|1|RoundsAreBounded
no_round_limit|no_round_limit|only|3,3,1|0|RoundsAreBounded
"
run_checks "$checks"

# What the end of a run leaves. The size is the messages, with two receivers of the signal.
module=RunLeftovers
constants() {
  echo "    Messages = {$1}"
  echo "    Receivers = {core, plugin}"
}
safety='TypeOK OneRunAtATime NoMessageTwice AStopHolds NoSignalTwice'
liveness='EveryMessageIsGiven EveryChangeIsOpened EverySignalIsHandled'

checks="
leftovers-safety|none|safety|m1, m2, m3|4|pass
leftovers-liveness|none|live|m1, m2, m3|3|pass
leftovers-reaches_given_after_a_stop|none|only|m1, m2, m3|1|NeverGivenAfterAStop
decided_before_lock|decided_before_lock|only|m1, m2|0|OneRunAtATime
interrupted_is_over|interrupted_is_over|only|m1, m2|0|OneRunAtATime
messages_in_memory|messages_in_memory|live|m1, m2|1|EveryMessageIsGiven
delivered_in_steps|delivered_in_steps|only|m1, m2|1|NoMessageTwice
stop_holds_nothing|stop_holds_nothing|only|m1, m2|1|AStopHolds
opening_in_memory|opening_in_memory|live|m1|1|EveryChangeIsOpened
marked_first|marked_first|live|m1|1|EverySignalIsHandled
failure_is_handled|failure_is_handled|live|m1|1|EverySignalIsHandled
no_signal_key|no_signal_key|only|m1|1|NoSignalTwice
"
run_checks "$checks"

module=TurnMessages
constants() {
  echo "    Messages = {$1}"
}
safety='TypeOK TheAnswerHadEveryMessage OneAnswer AMessageEndsNoTurn'
liveness='EveryMessageIsRead'

checks="
turn-safety|none|safety|m1, m2, m3|4|pass
turn-liveness|none|live|m1, m2|3|pass
turn-reaches_read_after_all|none|only|m1, m2|1|NeverReadAfterAll
turn-decided_before_lock|decided_before_lock|only|m1|0|TheAnswerHadEveryMessage
answer_counts|answer_counts|only|m1|0|TheAnswerHadEveryMessage
given_in_steps|given_in_steps|live|m1|1|EveryMessageIsRead
next_try_forgets|next_try_forgets|only|m1|1|TheAnswerHadEveryMessage
no_pass_fence|no_pass_fence|only|m1|1|TheAnswerHadEveryMessage
late_cancel|late_cancel|only|m1|0|AMessageEndsNoTurn
"
run_checks "$checks"

# The question of a run and its answer. It has no size.
module=AgentQuestion
constants() { :; }
safety='TypeOK AnAnswerIsHeardOnce OneReport ReportMeansOver AStopHolds'
liveness='EveryAnswerIsHeard EveryWorkIsReported'

checks="
question-safety|none|safety||6|pass
question-liveness|none|live||4|pass
question-reaches_read|none|only||0|NeverReadByItsRun
question-reaches_next_run|none|only||0|NeverStartsTheNext
answer_in_memory|answer_in_memory|live||1|EveryAnswerIsHeard
message_in_steps|message_in_steps|only||1|AnAnswerIsHeardOnce
read_keeps_it_owed|read_keeps_it_owed|only||0|AnAnswerIsHeardOnce
sent_while_working|sent_while_working|only||0|AnAnswerIsHeardOnce
reported_at_the_end|reported_at_the_end|only||0|ReportMeansOver
recovery_ends_it|recovery_ends_it|only||1|ReportMeansOver
stop_keeps_asking|stop_keeps_asking|only||1|AStopHolds
closed_in_silence|closed_in_silence|live||1|EveryWorkIsReported
"
run_checks "$checks"
tlc_summary
