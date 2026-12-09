#!/bin/sh
# Check the worker lease model with TLC, by hand. Never run by CI.
#
#   verification/leases/check.sh                     every check in the table below
#   verification/leases/check.sh fixed M2_adopt_any  only the ones named
#
# Needs Java 11+ and tla2tools.jar. Set TLA2TOOLS to the jar (default
# $AUTOPILOT_TOOLCHAIN_HOME/tla/tla2tools.jar) and JAVA to the java binary
# (default: java on PATH). TLC's full output, with the counterexample, goes to
# verification/leases/out/<check>.out (not committed). TLC stops at the first
# rule that breaks, so the trace is the shortest one for that rule.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
jar=${TLA2TOOLS:-${AUTOPILOT_TOOLCHAIN_HOME:-}/tla/tla2tools.jar}
java=${JAVA:-java}
[ -f "$jar" ] || { echo "tla2tools.jar not found at '$jar'; set TLA2TOOLS" >&2; exit 2; }

all='TypeOK OneActiveLease StaleWritesRejected CompletedRunNotRerun PlatformNeverEndsARun NoWorkLost HeldLeaseIsRunning'

# check | Mutation | FixKeyByLease | FixRecoverFinished | rules ("all" or a list) | expected
# Today's code keys the worker's turns by lease (FixKeyByLease, #931) and
# does not yet finish a taken completion in recover (FixRecoverFinished).
# The finding-stale/adopt checks put the worker back as it was before #931.
# The mutations run on the "fixed" model, so the rule they break is theirs alone.
checks="
fixed|none|TRUE|TRUE|all|pass
as-is|none|TRUE|FALSE|all|CompletedRunNotRerun
finding-rerun-after-restart|none|TRUE|FALSE|all|CompletedRunNotRerun
finding-stale-cancels-new-turn|none|FALSE|TRUE|PlatformNeverEndsARun|PlatformNeverEndsARun
finding-adopt-by-run-id|none|FALSE|TRUE|HeldLeaseIsRunning|HeldLeaseIsRunning
M1_disconnect_expires|M1_disconnect_expires|TRUE|TRUE|all|PlatformNeverEndsARun
M2_adopt_any|M2_adopt_any|TRUE|TRUE|all|HeldLeaseIsRunning
M3_complete_two_steps|M3_complete_two_steps|TRUE|TRUE|all|HeldLeaseIsRunning
M3_complete_two_steps-rerun|M3_complete_two_steps|TRUE|TRUE|CompletedRunNotRerun|CompletedRunNotRerun
M3b_expire_no_held_guard|M3b_expire_no_held_guard|TRUE|TRUE|all|pass (a miss, see README)
M4_shutdown_cancels|M4_shutdown_cancels|TRUE|TRUE|all|NoWorkLost
S_fence_ignores_epoch|S_fence_ignores_epoch|TRUE|TRUE|all|StaleWritesRejected
"

mkdir -p "$here/out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$here/WorkerLease.tla" "$work/"

echo "$checks" | while IFS='|' read -r name mutation bylease recover rules expected; do
  [ -n "$name" ] || continue
  if [ $# -gt 0 ]; then
    case " $* " in *" $name "*) ;; *) continue ;; esac
  fi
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
    echo "SPECIFICATION Spec"
    echo "CONSTRAINT Bounded"
    echo "INVARIANTS"
    for rule in $rules; do echo "    $rule"; done
  } >"$work/$name.cfg"
  started=$(date +%s)
  (cd "$work" && "$java" -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers auto \
      -metadir "$work/states-$name" -config "$name.cfg" WorkerLease.tla) >"$here/out/$name.out" 2>&1 || true
  took=$(( $(date +%s) - started ))
  broken=$(grep -o 'Invariant [A-Za-z]* is violated' "$here/out/$name.out" | awk '{print $2}' | head -1)
  steps=$(grep -c '^State [0-9]*:' "$here/out/$name.out" || true)
  states=$(grep -o '[0-9]* distinct states found' "$here/out/$name.out" | tail -1)
  error=$(grep -m1 -E 'Parse Error|Semantic error|deadlock reached|Error: (Parsing|TLC)' "$here/out/$name.out" || true)
  if [ -n "$broken" ]; then result="breaks $broken in $steps steps"; else result=pass; fi
  printf '%-32s %-46s expected: %-28s %s, %ss %s\n' "$name" "$result" "$expected" "$states" "$took" "$error"
done
