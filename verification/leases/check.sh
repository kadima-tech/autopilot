#!/bin/sh
# Check the worker lease model with TLC (verification/tlc.sh runs and reports
# each check; README.md says what each one is).
#
# check | Mutation | FixKeyByLease | FixRecoverFinished | FixInterruptOnce | FixInterruptCurrent | OneActiveIndex | FixGrantChecksDevice | FixRepeatComplete | FixSweepTaken | FixOneTransaction | MaxGone | MaxFails | MaxRecoveries | rules ("all" or a list) | expected
# The finding-* checks put the code back as it was before a fix; the mutations
# run on today's code, so the rule they break is theirs alone. M3b is a
# documented miss: it must keep passing until the model can see the guard.
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start WorkerLease "$@"

all='TypeOK OneActiveLease HeldRunNotQueued NoLeaseOnGoneDevice StaleWritesRejected CompletedRunNotRerun EndsOnce FinishedTurnNotRedone RunningRunGoesOn PlatformNeverEndsARun NoWorkLost ReconnectKeepsOnlyOwnLease HeldLeaseIsRunning'

checks="
fixed|none|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|all|pass
device-goes|none|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|1|0|1|all|pass
write-refused|none|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|1|1|all|pass
interrupt-once-alone|none|TRUE|TRUE|TRUE|FALSE|FALSE|TRUE|TRUE|TRUE|FALSE|0|0|2|all|pass
finding-double-interrupt|none|TRUE|TRUE|FALSE|FALSE|FALSE|TRUE|TRUE|TRUE|FALSE|0|0|2|OneActiveLease|OneActiveLease
finding-late-interrupt|none|TRUE|TRUE|FALSE|FALSE|TRUE|TRUE|TRUE|TRUE|FALSE|0|0|2|HeldRunNotQueued|HeldRunNotQueued
finding-lease-on-gone-device|none|TRUE|TRUE|TRUE|TRUE|TRUE|FALSE|TRUE|TRUE|TRUE|1|0|2|all|NoLeaseOnGoneDevice
as-is|none|TRUE|FALSE|FALSE|FALSE|FALSE|TRUE|FALSE|FALSE|FALSE|0|0|2|CompletedRunNotRerun|CompletedRunNotRerun
finding-rerun-after-restart|none|TRUE|FALSE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|all|CompletedRunNotRerun
finding-stale-cancels-new-turn|none|FALSE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|PlatformNeverEndsARun|PlatformNeverEndsARun
finding-adopt-by-run-id|none|FALSE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|HeldLeaseIsRunning|HeldLeaseIsRunning
finding-completion-sent-once|none|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|FALSE|TRUE|TRUE|0|0|2|all|FinishedTurnNotRedone
finding-ending-not-swept|none|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|FALSE|TRUE|0|1|2|all|RunningRunGoesOn
finding-expiry-in-two-steps|none|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|FALSE|0|1|2|all|RunningRunGoesOn
M1_disconnect_expires|M1_disconnect_expires|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|all|PlatformNeverEndsARun
M2_adopt_any|M2_adopt_any|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|all|HeldLeaseIsRunning
M2_adopt_any-restart|M2_adopt_any|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|ReconnectKeepsOnlyOwnLease|ReconnectKeepsOnlyOwnLease
M3_complete_two_steps|M3_complete_two_steps|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|all|HeldLeaseIsRunning
M3_complete_two_steps-rerun|M3_complete_two_steps|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|CompletedRunNotRerun|CompletedRunNotRerun
M3b_expire_no_held_guard|M3b_expire_no_held_guard|TRUE|TRUE|TRUE|FALSE|TRUE|TRUE|TRUE|TRUE|FALSE|0|0|2|all|pass
M4_shutdown_cancels|M4_shutdown_cancels|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|all|NoWorkLost
N_takes_a_repeat_again|N_takes_a_repeat_again|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|all|EndsOnce
S_fence_ignores_epoch|S_fence_ignores_epoch|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|TRUE|0|0|2|all|StaleWritesRejected
"

for check in $checks; do
  IFS='|' read -r name mutation bylease recover once current index device repeat sweep together gone fails recoveries rules expected <<CHECK
$check
CHECK
  tlc_wanted "$name" "$expected" "$@" || continue
  [ "$rules" = all ] && rules=$all
  {
    echo "CONSTANTS"
    echo "    Workers = {w1, w2}"
    echo "    MaxRecoveries = $recoveries"
    echo "    MaxWorkerRestarts = 1"
    echo "    MaxServerRestarts = 1"
    echo "    MaxDisconnects = 1"
    echo "    Mutation = \"$mutation\""
    echo "    FixKeyByLease = $bylease"
    echo "    FixRecoverFinished = $recover"
    echo "    FixInterruptOnce = $once"
    echo "    FixInterruptCurrent = $current"
    echo "    OneActiveIndex = $index"
    echo "    FixGrantChecksDevice = $device"
    echo "    FixRepeatComplete = $repeat"
    echo "    FixSweepTaken = $sweep"
    echo "    FixOneTransaction = $together"
    echo "    MaxGone = $gone"
    echo "    MaxFails = $fails"
    echo "SPECIFICATION Spec"
    echo "CONSTRAINT Bounded"
    echo "SYMMETRY WorkerSymmetry"
    echo "INVARIANTS"
    for rule in $rules; do echo "    $rule"; done
  } >"$work/$name.cfg"
  tlc_check "$name" "$expected"
done

tlc_summary
