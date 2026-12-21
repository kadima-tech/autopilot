#!/bin/sh
# Check the run lifecycle model with TLC (verification/tlc.sh runs and reports
# each check; README.md says what each one is).
#
# check | Mutation | liveness (yes/no) | expected
# `expected` checks every rule; each mutation checks the safety rules (and the
# liveness ones when it says yes) and must break the rule named.
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start RunLifecycle "$@"
TLC_FLAGS="-deadlock ${TLC_FLAGS:-}"

safety='TypeOK LeaseMatchesStatus ReconnectKeepsOnlyOwnLease LiveLeaseIsHeld StaleWritesRejected CompletedWorkIsPushed OnlyUserOrHarnessEndsARun AtMostOnePR VMsNeedALiveLease'
liveness='TerminalIsFinal QueuedIsLeased CompletedGetsPR NoOrphanVMs WorkersLetGo'

checks="
expected|none|yes|pass
no_fence|no_fence|no|StaleWritesRejected
complete_without_push|complete_without_push|no|CompletedWorkIsPushed
platform_fails|platform_fails|no|OnlyUserOrHarnessEndsARun
no_pr_idempotency|no_pr_idempotency|no|AtMostOnePR
vm_unfenced|vm_unfenced|no|VMsNeedALiveLease
adopt_any|adopt_any|no|ReconnectKeepsOnlyOwnLease
no_vm_reaper|no_vm_reaper|yes|NoOrphanVMs
"

for check in $checks; do
  IFS='|' read -r name mutation live expected <<CHECK
$check
CHECK
  tlc_wanted "$name" "$expected" "$@" || continue
  {
    echo "CONSTANTS"
    echo "    Workers = {w1, w2}"
    echo "    VMs = {v1}"
    echo "    MaxRecoveries = 1"
    echo "    MaxFaults = 3"
    echo "    Mutation = \"$mutation\""
    echo "SPECIFICATION Spec"
    echo "INVARIANTS"
    for rule in $safety; do echo "    $rule"; done
    if [ "$live" = yes ]; then
      echo "PROPERTIES"
      for rule in $liveness; do echo "    $rule"; done
    fi
  } >"$work/$name.cfg"
  tlc_check "$name" "$expected"
done

tlc_summary
