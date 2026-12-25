#!/bin/sh
# Check the delegation model with TLC (../tlc.sh runs and reports each check;
# README.md says what each one is).
#
# check | Mutation | rules (safety, live, or only: just the rule it must break) | delegations | faults | expected
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start DelegationReport "$@"
TLC_FLAGS="-deadlock ${TLC_FLAGS:-}"

safety='TypeOK OneRunAtATime EveryRunHasAReturnAddress EveryEndIsReported AtMostOneReport ReportMeansStopped HandledMeansATurnHadIt HandledOnce'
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
OLDIFS=$IFS
IFS='
'
for check in $checks; do
  IFS='|' read -r name mutation rules delegations faults expected <<CHECK
$check
CHECK
  IFS=$OLDIFS
  if tlc_wanted "$name" "$expected" "$@"; then
    {
      echo "CONSTANTS"
      echo "    Delegations = {$delegations}"
      echo "    MaxEpisodes = 2"
      echo "    MaxFaults = $faults"
      echo "    Mutation = \"$mutation\""
      case $rules in
        live)
          echo "SPECIFICATION Spec"
          echo "PROPERTIES"
          [ "$expected" = pass ] || liveness=$expected
          for rule in $liveness; do echo "    $rule"; done ;;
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
tlc_summary
