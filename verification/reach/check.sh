#!/bin/sh
# Check the reach model with TLC (../tlc.sh runs and reports it).
#
# check | Mutation | epochs | links | faults | rules | expected
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start ReachLinks "$@"
TLC_FLAGS="-deadlock ${TLC_FLAGS:-}"
safety='OneTurnPerComputer NothingRunsAlone LinksAreNotResumed'
checks="
safety|none|3|4|3|safety|pass
liveness|none|2|3|2|live|pass
reaches_second_turn|none|2|2|0|safety|NeverASecondTurn
link_outlives_lease|link_outlives_lease|2|2|0|live|ReachEndsWithItsLease
no_silence_limit|no_silence_limit|2|2|1|live|ReachEndsWithItsLease
old_links_stay|old_links_stay|2|2|0|safety|OneTurnPerComputer
link_resumes|link_resumes|2|2|1|safety|LinksAreNotResumed
orphans_stay|orphans_stay|2|2|1|safety|NothingRunsAlone
ended_lease_links|ended_lease_links|2|2|0|live|OpensForALiveLease
"
OLDIFS=$IFS
IFS='
'
for check in $checks; do
  IFS='|' read -r name mutation epochs links faults rules expected <<CHECK
$check
CHECK
  IFS=$OLDIFS
  if tlc_wanted "$name" "$expected" "$@"; then
    {
      echo "CONSTANTS"
      echo "    MaxEpoch = $epochs"
      echo "    MaxLinks = $links"
      echo "    MaxFaults = $faults"
      echo "    Mutation = \"$mutation\""
      echo "SPECIFICATION Spec"
      if [ "$expected" = pass ]; then
        echo "INVARIANTS"
        for rule in $safety; do echo "    $rule"; done
        echo "PROPERTIES"
        echo "    OpensForALiveLease"
        [ "$rules" != live ] || echo "    ReachEndsWithItsLease"
      elif [ "$rules" = live ]; then printf 'PROPERTIES\n    %s\n' "$expected"
      else printf 'INVARIANTS\n    %s\n' "$expected"; fi
    } >"$work/$name.cfg"
    tlc_check "$name" "$expected"
  fi
  IFS='
'
done
IFS=$OLDIFS
tlc_summary
