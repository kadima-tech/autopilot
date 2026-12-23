#!/bin/sh
# Check the environment switch model with TLC (verification/tlc.sh runs and
# reports each check; README.md says what each one is).
#
# check | Mutation | rules (safety, live, or only: just the rule it must break) | faults | ephemeral ids | expected
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start EnvSwitch "$@"
TLC_FLAGS="-deadlock ${TLC_FLAGS:-}"

safety='TypeOK OneActiveHolder LeaseMatchesStatus ReconnectKeepsOnlyOwnLease LiveLeaseIsHeld StaleWritesRejected SwitchMovesTheWork SwitchStopsTheOldHarness RunsWhereItFits LeasedDeviceIsKept PlatformDestroysNoWork'
liveness='SwitchSettles SealedMovesOrResumes QueuedIsPlaced NoOrphanDevice FinishedLeavesNothing'

checks="
safety|none|safety|3||pass
safety-ephemeral|none|safety|1|e1|pass
liveness|none|live|2||pass
liveness-ephemeral|none|live|1|e1|pass
reaches_two_moves|none|only|0||NeverMovesTwiceAndCompletes
no_fence|no_fence|safety|2||StaleWritesRejected
adopt_any|adopt_any|only|2||ReconnectKeepsOnlyOwnLease
commit_before_seal|commit_before_seal|safety|1||SwitchStopsTheOldHarness
seal_without_push|seal_without_push|safety|1||SwitchMovesTheWork
seal_no_switch_id|seal_no_switch_id|safety|1||SwitchStopsTheOldHarness
commit_stale_target|commit_stale_target|safety|1||ReconnectKeepsOnlyOwnLease
commit_two_steps|commit_two_steps|safety|0||LeaseMatchesStatus
commit_ended_lease|commit_ended_lease|safety|2||OneActiveHolder
switch_in_memory|switch_in_memory|live|1||SealedMovesOrResumes
land_on_target_only|land_on_target_only|safety|1||SwitchMovesTheWork
claim_not_transferred|claim_not_transferred|safety|1||LeasedDeviceIsKept
commit_keeps_needs|commit_keeps_needs|safety|1||RunsWhereItFits
destroy_without_rescue|destroy_without_rescue|safety|1|e1|PlatformDestroysNoWork
gone_keeps_lease|gone_keeps_lease|safety|2|e1|RunsWhereItFits
forget_on_abort|forget_on_abort|live|1|e1|NoOrphanDevice
no_reaper|no_reaper|live|1|e1|NoOrphanDevice
no_deadline|no_deadline|live|1|e1|SwitchSettles
no_resume|no_resume|live|1||SealedMovesOrResumes
"
OLDIFS=$IFS
IFS='
'
for check in $checks; do
  IFS='|' read -r name mutation rules faults ephemeral expected <<CHECK
$check
CHECK
  IFS=$OLDIFS
  if tlc_wanted "$name" "$expected" "$@"; then
    {
      echo "CONSTANTS"
      echo "    BaseStatic = {s1}"
      echo "    SpecialStatic = {s2, s3}"
      echo "    Ephemeral = {$ephemeral}"
      echo "    MaxRecoveries = 1"
      echo "    MaxSwitches = 2"
      echo "    MaxFaults = $faults"
      echo "    Mutation = \"$mutation\""
      if [ "$rules" = live ]; then
        echo "SPECIFICATION Spec"
        echo "PROPERTIES"
        # A variant checks only its own rule: tlc.sh reads one broken property, not a list.
        if [ "$expected" = pass ]; then
          for rule in $liveness; do
            # TLC refuses a property over an empty set as a tautology.
            case "$rule$ephemeral" in NoOrphanDevice | FinishedLeavesNothing) continue ;; esac
            echo "    $rule"
          done
        else echo "    $expected"; fi
      elif [ "$rules" = only ]; then
        echo "SPECIFICATION SafetySpec"
        echo "INVARIANTS $expected"
      else
        echo "SPECIFICATION SafetySpec"
        echo "INVARIANTS"
        for rule in $safety; do echo "    $rule"; done
      fi
    } >"$work/$name.cfg"
    tlc_check "$name" "$expected"
  fi
  IFS='
'
done
IFS=$OLDIFS
tlc_summary
