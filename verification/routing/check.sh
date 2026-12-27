#!/bin/sh
# Check the job routing model with TLC (verification/tlc.sh runs and reports
# each check; README.md says what each one is).
#
# check | Mutation | jobs | rules | expected
# Checks named *phone* may unplug the phone twice; in checks named *turn* or
# ranked*, any2 and any3 are chat turns and the others runs; in checks named *guests*
# the host has room for two devices, of which one may run macOS; in checks
# named *ranked* ranking decides.
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start JobRouting "$@"
TLC_FLAGS="-deadlock ${TLC_FLAGS:-}"
safety='NeedsMet OneJobPerSlot QuotaRespected GuestLimitRespected'
liveness='SatisfiableIsPlaced GuessesNeverBlock UnplaceableIsSaid'
all='"any1", "any2", "xcode", "vm", "android", "gpu", "guess"'
checks="
safety|none|$all|safety|pass
liveness-scarce|none|\"any1\", \"any2\", \"xcode\", \"gpu\", \"guess\"|live|pass
liveness-guesses|none|\"any1\", \"xcode\", \"guess\", \"maybe\"|live|pass
liveness-quota|none|\"any1\", \"xcode\", \"vm\", \"android\", \"guess\"|live|pass
safety-phone|none|\"any1\", \"xcode\", \"vm\", \"android\", \"ios\"|safety|pass
liveness-phone|none|\"any1\", \"xcode\", \"vm\", \"ios\"|live|pass
safety-guesses|none|\"any1\", \"xcode\", \"vm\", \"guess\", \"maybe\"|safety|pass
safety-turns|none|\"any1\", \"any2\", \"any3\", \"xcode\", \"guess\"|safety|pass
liveness-turns|none|\"any1\", \"any2\", \"any3\", \"xcode\"|live|pass
safety-guests|none|\"any1\", \"xcode\", \"vm\", \"sim\", \"android\"|safety|pass
safety-ranked-turns|none|\"any1\", \"any2\", \"any3\", \"xcode\", \"guess\"|safety|pass
liveness-ranked-turns|none|\"any1\", \"any2\", \"any3\", \"xcode\"|live|pass
liveness-ranked-turns-made|none|\"any1\", \"any2\", \"xcode\", \"vm\"|live|pass
liveness-guests|none|\"any1\", \"vm\", \"sim\", \"android\"|live|pass
one_turn|one_turn|\"any1\", \"any2\", \"any3\", \"xcode\"|live|SatisfiableIsPlaced
ranked_past_older|ranked_past_older|\"any1\", \"any2\", \"any3\", \"xcode\"|live|SatisfiableIsPlaced
phone_anywhere|phone_anywhere|\"any1\", \"ios\"|safety|NeedsMet
fleet_check|fleet_check|\"any1\", \"xcode\"|safety|NeedsMet
quota_counts_ready|quota_counts_ready|\"vm\", \"android\"|safety|QuotaRespected
guests_uncounted|guests_uncounted|\"vm\", \"sim\"|safety|GuestLimitRespected
guests_never_yield|guests_never_yield|\"vm\", \"sim\"|live|SatisfiableIsPlaced
younger_takes_room|younger_takes_room|\"vm\", \"android\", \"any1\"|live|SatisfiableIsPlaced
newest_first|newest_first|\"any1\", \"any2\", \"xcode\"|live|SatisfiableIsPlaced
warm_blocks|warm_blocks|\"vm\", \"android\"|live|SatisfiableIsPlaced
guesses_block|guesses_block|\"any1\", \"guess\"|live|GuessesNeverBlock
silent_wait|silent_wait|\"any1\", \"gpu\"|live|UnplaceableIsSaid
"
OLDIFS=$IFS
IFS='
'
for check in $checks; do
  IFS='|' read -r name mutation jobs rules expected <<CHECK
$check
CHECK
  IFS=$OLDIFS
  if tlc_wanted "$name" "$expected" "$@"; then
    {
      echo "CONSTANTS"
      echo "    Jobs = {$jobs}"
      case "$name" in *turn*|ranked*) echo "    Chats = {\"any2\", \"any3\"}" ;; *) echo "    Chats = {}" ;; esac
      case "$name" in
        *guests*) echo "    Ephemeral = {\"e1\", \"e2\", \"e3\"}"; echo "    Quota = 2" ;;
        *) echo "    Ephemeral = {\"e1\", \"e2\"}"; echo "    Quota = 1" ;;
      esac
      echo "    GuestLimit = 1"
      echo "    MaxCreateFailures = 2"
      case "$name" in *phone*) echo "    MaxUnplugs = 2" ;; *) echo "    MaxUnplugs = 0" ;; esac
      case "$name" in *ranked*) echo "    Ranked = TRUE" ;; *) echo "    Ranked = FALSE" ;; esac
      echo "    Mutation = \"$mutation\""
      echo "SPECIFICATION Spec"
      echo "INVARIANTS"
      for rule in $safety; do echo "    $rule"; done
      if [ "$rules" = live ]; then
        echo "PROPERTIES"
        if [ "$expected" = pass ]; then
          for rule in $liveness; do
            # TLC refuses a property over an empty set as a tautology.
            case "$rule $jobs" in "GuessesNeverBlock "*guess*) ;; "GuessesNeverBlock "*) continue ;; esac
            echo "    $rule"
          done
        else echo "    $expected"; fi
      fi
    } >"$work/$name.cfg"
    tlc_check "$name" "$expected"
  fi
  IFS='
'
done
IFS=$OLDIFS
tlc_summary
