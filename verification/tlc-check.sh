#!/bin/sh
# Check one TLA+ model with TLC. Never run by CI.
#
#   verification/tlc-check.sh <model dir>                 every check in <model dir>/checks
#   verification/tlc-check.sh <model dir> fixed as-is     only the ones named
#
# <model dir>/checks holds header lines and one line per check:
#
#   spec=<module>                 the .tla file to check (without .tla)
#   constants=<A>=<v>; <B>=<v>    constants every check gets
#   rules=<Inv> <Inv> ...         the invariants "all" stands for
#   constraint=<Op>               optional state constraint
#   options=<flags>               optional extra TLC flags (e.g. -deadlock)
#   <check>|<A>=<v>; ...|<rules>|<expected>
#
# A check's constants override the defaults of the same name. <rules> is "all"
# or a list. <expected> is `pass`, `any` (some rule breaks) or the rule that
# must break. Each output line starts with `ok` when the result is that, and
# with `DRIFT` when it is not: a mutation that no longer breaks its rule, or a
# `fixed` model that now breaks one, means the model and the code have parted.
# The last line is `summary: <n> checks, <m> drifted, <k> did not finish`; the
# exit status is 1 when any check drifted and 2 when TLC could not run. The
# formal-verification plugin's after-run check reads these lines
# (verification/models.json).
#
# Needs Java 11+ and tla2tools.jar. Set TLA2TOOLS to the jar (default
# $AUTOPILOT_TOOLCHAIN_HOME/tla/tla2tools.jar) and JAVA to the java binary
# (default: java on PATH). TLC's full output, with the counterexample, goes to
# <model dir>/out/<check>.out (not committed). TLC searches breadth first and
# stops at the first rule that breaks, so the trace is a shortest one.
set -eu

[ $# -ge 1 ] || { echo "usage: $0 <model dir> [check ...]" >&2; exit 2; }
here=$(cd "$1" && pwd)
shift
jar=${TLA2TOOLS:-${AUTOPILOT_TOOLCHAIN_HOME:-}/tla/tla2tools.jar}
java=${JAVA:-java}
[ -f "$jar" ] || { echo "tla2tools.jar not found at '$jar'; set TLA2TOOLS" >&2; exit 2; }
[ -f "$here/checks" ] || { echo "no checks file in $here" >&2; exit 2; }

header() { sed -n "s/^$1=//p" "$here/checks" | head -1; }
spec=$(header spec)
defaults=$(header constants)
all=$(header rules)
constraint=$(header constraint)
options=$(header options)
[ -f "$here/$spec.tla" ] || { echo "spec $spec.tla not found in $here" >&2; exit 2; }

mkdir -p "$here/out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$here"/*.tla "$work/"
: >"$work/drifted"
: >"$work/ran"
: >"$work/broken-tool"

# Defaults first, then the check's own, so the last assignment of a name wins.
constants() {
  printf '%s;%s\n' "$defaults" "$1" | tr ';' '\n' | awk -F= '
    { sub(/^[ \t]+/, ""); sub(/[ \t]+$/, "") }
    NF == 0 || $0 == "" { next }
    { name = $1; sub(/[ \t]+$/, "", name); value = substr($0, index($0, "=") + 1); sub(/^[ \t]+/, "", value)
      if (!(name in seen)) order[++n] = name; seen[name] = value }
    END { for (i = 1; i <= n; i++) printf "    %s = %s\n", order[i], seen[order[i]] }'
}

grep -v -e '^#' -e '^[a-z]*=' "$here/checks" | while IFS='|' read -r name overrides rules expected; do
  [ -n "$name" ] || continue
  if [ $# -gt 0 ]; then
    case " $* " in *" $name "*) ;; *) continue ;; esac
  fi
  [ "$rules" = all ] && rules=$all
  {
    echo "CONSTANTS"
    constants "$overrides"
    echo "SPECIFICATION Spec"
    [ -z "$constraint" ] || echo "CONSTRAINT $constraint"
    echo "INVARIANTS"
    for rule in $rules; do echo "    $rule"; done
  } >"$work/$name.cfg"
  started=$(date +%s)
  # shellcheck disable=SC2086
  (cd "$work" && "$java" -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers auto $options \
      -metadir "$work/states-$name" -config "$name.cfg" "$spec.tla") >"$here/out/$name.out" 2>&1 || true
  took=$(( $(date +%s) - started ))
  broken=$(grep -o 'Invariant [A-Za-z]* is violated' "$here/out/$name.out" | awk '{print $2}' | head -1)
  steps=$(grep -c '^State [0-9]*:' "$here/out/$name.out" || true)
  states=$(grep -o '[0-9]* distinct states found' "$here/out/$name.out" | tail -1)
  error=$(grep -m1 -E 'Parse Error|Semantic error|deadlock reached|Error: (Parsing|TLC)|Attempted to|is not enumerable' "$here/out/$name.out" || true)
  finished=$(grep -c -E 'Model checking completed|Invariant [A-Za-z]* is violated' "$here/out/$name.out" || true)
  if [ -n "$broken" ]; then result="breaks $broken in $steps steps"; else result=pass; fi
  if [ -n "$error" ] || [ "$finished" -eq 0 ]; then
    status=ERROR result="did not finish"
    echo "$name" >>"$work/broken-tool"
  else
    case "$expected" in
      pass) [ -z "$broken" ] && status=ok || status=DRIFT ;;
      any) [ -n "$broken" ] && status=ok || status=DRIFT ;;
      *) [ "$broken" = "$expected" ] && status=ok || status=DRIFT ;;
    esac
  fi
  [ "$status" = DRIFT ] && echo "$name" >>"$work/drifted"
  echo "$name" >>"$work/ran"
  printf '%-5s %-32s %-46s expected: %-24s %s, %ss %s\n' "$status" "$name" "$result" "$expected" "$states" "$took" "$error"
done

ran=$(wc -l <"$work/ran" | tr -d ' ')
drifted=$(wc -l <"$work/drifted" | tr -d ' ')
errors=$(wc -l <"$work/broken-tool" | tr -d ' ')
echo "summary: $ran checks, $drifted drifted, $errors did not finish"
[ "$errors" -eq 0 ] || exit 2
[ "$drifted" -eq 0 ] || exit 1
