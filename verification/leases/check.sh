#!/bin/sh
# Check the worker lease model with TLC (verification/tlc.sh runs and reports
# each check; README.md says what each one is).
#
# check | Mutation | FixKeyByLease | FixRecoverFinished | FixInterruptOnce | FixInterruptCurrent | OneActiveIndex | rules ("all" or a list) | expected
# The finding-* checks put the code back as it was before a fix; the mutations
# run on today's code, so the rule they break is theirs alone. M3b is a
# documented miss: it must keep passing until the model can see the guard.
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start WorkerLease "$@"

all='TypeOK OneActiveLease HeldRunNotQueued StaleWritesRejected CompletedRunNotRerun PlatformNeverEndsARun NoWorkLost ReconnectKeepsOnlyOwnLease HeldLeaseIsRunning'

checks="
fixed|none|TRUE|TRUE|TRUE|TRUE|TRUE|all|pass
interrupt-once-alone|none|TRUE|TRUE|TRUE|FALSE|FALSE|all|pass
finding-double-interrupt|none|TRUE|TRUE|FALSE|FALSE|FALSE|OneActiveLease|OneActiveLease
finding-late-interrupt|none|TRUE|TRUE|FALSE|FALSE|TRUE|all|HeldRunNotQueued
as-is|none|TRUE|FALSE|FALSE|FALSE|FALSE|all|CompletedRunNotRerun
finding-rerun-after-restart|none|TRUE|FALSE|TRUE|TRUE|TRUE|all|CompletedRunNotRerun
finding-stale-cancels-new-turn|none|FALSE|TRUE|TRUE|TRUE|TRUE|PlatformNeverEndsARun|PlatformNeverEndsARun
finding-adopt-by-run-id|none|FALSE|TRUE|TRUE|TRUE|TRUE|HeldLeaseIsRunning|HeldLeaseIsRunning
M1_disconnect_expires|M1_disconnect_expires|TRUE|TRUE|TRUE|TRUE|TRUE|all|PlatformNeverEndsARun
M2_adopt_any|M2_adopt_any|TRUE|TRUE|TRUE|TRUE|TRUE|all|HeldLeaseIsRunning
M2_adopt_any-restart|M2_adopt_any|TRUE|TRUE|TRUE|TRUE|TRUE|ReconnectKeepsOnlyOwnLease|ReconnectKeepsOnlyOwnLease
M3_complete_two_steps|M3_complete_two_steps|TRUE|TRUE|TRUE|TRUE|TRUE|all|HeldLeaseIsRunning
M3_complete_two_steps-rerun|M3_complete_two_steps|TRUE|TRUE|TRUE|TRUE|TRUE|CompletedRunNotRerun|CompletedRunNotRerun
M3b_expire_no_held_guard|M3b_expire_no_held_guard|TRUE|TRUE|TRUE|FALSE|TRUE|all|pass
M4_shutdown_cancels|M4_shutdown_cancels|TRUE|TRUE|TRUE|TRUE|TRUE|all|NoWorkLost
S_fence_ignores_epoch|S_fence_ignores_epoch|TRUE|TRUE|TRUE|TRUE|TRUE|all|StaleWritesRejected
"

for check in $checks; do
  IFS='|' read -r name mutation bylease recover once current index rules expected <<CHECK
$check
CHECK
  tlc_wanted "$name" "$expected" "$@" || continue
  [ "$rules" = all ] && rules=$all
  {
    echo "CONSTANTS"
    echo "    Workers = {w1, w2}"
    echo "    MaxRecoveries = 2"
    echo "    MaxWorkerRestarts = 1"
    echo "    MaxServerRestarts = 1"
    echo "    MaxDisconnects = 1"
    echo "    Mutation = \"$mutation\""
    echo "    FixKeyByLease = $bylease"
    echo "    FixRecoverFinished = $recover"
    echo "    FixInterruptOnce = $once"
    echo "    FixInterruptCurrent = $current"
    echo "    OneActiveIndex = $index"
    echo "SPECIFICATION Spec"
    echo "CONSTRAINT Bounded"
    echo "SYMMETRY WorkerSymmetry"
    echo "INVARIANTS"
    for rule in $rules; do echo "    $rule"; done
  } >"$work/$name.cfg"
  tlc_check "$name" "$expected"
done

tlc_summary
