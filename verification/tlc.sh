# Shared by every model's check.sh (sourced, POSIX sh): runs TLC once per
# check and reports it in the form verification/models.json promises.
#
# A check.sh sources this file, calls `tlc_start <Module> "$@"` with the spec
# next to it, then for every check `tlc_wanted <name> <expected> "$@"` (is it
# selected?), writes "$work/<name>.cfg" and calls `tlc_check <name>
# <expected>`, and ends with `tlc_summary`.
#
# <expected> is `pass`, `any` (some property breaks) or the property that must
# break. Each line starts with `ok` when TLC gave that, `DRIFT` when it did not
# (a mutation that no longer breaks its rule, or a correct model that now
# breaks one) and `ERROR` when TLC did not finish. The last line is
# `summary: <n> checks, <m> drifted, <k> did not finish`; the exit status is 1
# when a check drifted and 2 when TLC could not run.
#
# A check that must break a rule runs on one TLC worker: several race, and can
# report a later break of another rule before the first one.
#
#   check.sh                 every check
#   check.sh fixed M2        only the ones named
#   check.sh --list          the check names and what each expects, one per line
#
# Needs Java 11+ and tla2tools.jar: TLA2TOOLS names the jar (default
# $AUTOPILOT_TOOLCHAIN_HOME/tla/tla2tools.jar, which verification/install-tools.sh
# installs with its libraries in lib/ next to it), JAVA the java binary (default:
# java on PATH), TLC_FLAGS extra TLC options and JAVA_OPTS extra JVM options. TLC's full output, with the
# counterexample, goes to <model>/out/<check>.out (git-ignored).

tlc_start() {
  module=$1
  shift
  here=$(cd "$(dirname "$0")" && pwd)
  verification=$(cd "$here/.." && pwd)
  case " $* " in *" --list "*) listing=true; return 0 ;; esac
  listing=false
  jar=${TLA2TOOLS:-${AUTOPILOT_TOOLCHAIN_HOME:-}/tla/tla2tools.jar}
  java=${JAVA:-java}
  [ -f "$jar" ] || { echo "tla2tools.jar not found at '$jar'; set TLA2TOOLS or run verification/install-tools.sh" >&2; exit 2; }
  mkdir -p "$here/out"
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  cp "$verification"/*.tla "$here"/*.tla "$work/"
  : >"$work/drifted"
  : >"$work/ran"
  : >"$work/broken-tool"
}

tlc_wanted() {
  name=$1 expected=$2
  shift 2
  if $listing; then
    echo "$name $expected"
    return 1
  fi
  [ $# -gt 0 ] || return 0
  case " $* " in *" $name "*) return 0 ;; esac
  return 1
}

tlc_check() {
  name=$1 expected=$2
  case "$expected" in pass) workers=auto ;; *) workers=1 ;; esac
  out="$here/out/$name.out"
  started=$(date +%s)
  # shellcheck disable=SC2086
  (cd "$work" && "$java" -XX:+UseParallelGC ${JAVA_OPTS:-} -cp "$jar:$(dirname "$jar")/lib/*" tlc2.TLC -workers "$workers" ${TLC_FLAGS:-} \
      -metadir "$work/states-$name" -config "$name.cfg" "$module.tla") >"$out" 2>&1 || true
  took=$(( $(date +%s) - started ))
  broken=$(grep -o -E '(Invariant|Temporal property|Action property) [A-Za-z0-9_]* (is|was) violated' "$out" | awk '{print $(NF-2)}' | head -1)
  [ -n "$broken" ] || ! grep -q 'Temporal properties were violated' "$out" || broken=temporal
  steps=$(grep -c '^State [0-9]*:' "$out" || true)
  states=$(grep -o '[0-9]* distinct states found' "$out" | tail -1)
  error=$(grep -m1 -E 'Parse Error|Semantic error|deadlock reached|Error: (Parsing|TLC)' "$out" || true)
  finished=$(grep -c -E 'Model checking completed|(Invariant|Temporal property|Action property) [A-Za-z0-9_]* (is|was) violated|Temporal properties were violated' "$out" || true)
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
  [ "$status" != DRIFT ] || echo "$name" >>"$work/drifted"
  echo "$name" >>"$work/ran"
  printf '%-5s %-32s %-46s expected: %-24s %s, %ss %s\n' "$status" "$name" "$result" "$expected" "$states" "$took" "$error"
}

tlc_summary() {
  $listing && exit 0
  ran=$(wc -l <"$work/ran" | tr -d ' ')
  drifted=$(wc -l <"$work/drifted" | tr -d ' ')
  errors=$(wc -l <"$work/broken-tool" | tr -d ' ')
  echo "summary: $ran checks, $drifted drifted, $errors did not finish"
  [ "$errors" -eq 0 ] || exit 2
  [ "$drifted" -eq 0 ] || exit 1
  exit 0
}
