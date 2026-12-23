#!/bin/sh
# Check the attached device model with TLC (../tlc.sh runs and reports it).
#
# check | Mutation | phones | emulators | wanting | faults | moves | rules | expected
set -eu
. "$(dirname "$0")/../tlc.sh"
tlc_start AttachedDevices "$@"
TLC_FLAGS="-deadlock ${TLC_FLAGS:-}"
safety='OneDriver OnlyHolderDrives HoldHasOwner HeldIsReachable OnlyHoldersInstalls EmulatorHasRecord'
phone_liveness='WaitersAreServed AbsentIsReleased ClosingEnds PhonesAreCleaned'
emulator_liveness='WaitersAreServed AbsentIsReleased ClosingEnds EmulatorsAreCleaned'
two='"iphone", "pixel"'
made='"sim", "avd"'
checks="
safety-phones|none|$two||both|3|2|safety|pass
safety-mixed|none|$two||mixed|3|2|safety|pass
safety-emulators|none||$made|both|2|2|safety|pass
safety-emulators-mixed|none||$made|mixed|2|2|safety|pass
liveness-phones|none|$two||both|1|1|live|pass
liveness-phones-unplugged|none|$two||both|2|0|live|pass
liveness-mixed|none|$two||mixed|1|1|live|pass
liveness-mixed-unplugged|none|$two||mixed|2|0|live|pass
liveness-emulators|none||$made|both|1|1|live|pass
liveness-one-emulator|none||\"avd\"|both|2|1|live|pass
reaches_phone_by_switch|none|$two||both|0|1|safety|NeverDrivesAfterSwitch
reaches_emulator_reuse|none||\"avd\"|both|0|0|live|NeverReused
free_before_closed|free_before_closed|$two||both|1|0|safety|OneDriver
free_before_closed-emulator|free_before_closed||\"avd\"|both|0|0|safety|OneDriver
offer_before_reconcile|offer_before_reconcile|$two||both|1|0|safety|OneDriver
lease_end_keeps_hold|lease_end_keeps_hold|$two||both|1|0|safety|HoldHasOwner
abort_keeps_claim|abort_keeps_claim|$two||both|0|1|safety|HoldHasOwner
replug_keeps_hold|replug_keeps_hold|$two||both|1|0|safety|HeldIsReachable
no_cleanup|no_cleanup||\"avd\"|both|0|0|safety|OnlyHoldersInstalls
clean_before_close|clean_before_close||\"avd\"|both|0|0|safety|OnlyHoldersInstalls
offer_uncleaned|offer_uncleaned||\"avd\"|both|1|0|safety|OnlyHoldersInstalls
crashed_stays_dirty|crashed_stays_dirty||\"avd\"|both|1|0|live|EmulatorsAreCleaned
remove_held|remove_held||\"avd\"|both|0|1|live|HeldEmulatorIsKept
forget_on_loss|forget_on_loss||\"avd\"|both|1|0|safety|EmulatorHasRecord
commit_without_phone|commit_without_phone|$two||both|1|1|live|SwitchArrivesWithPhones
hold_and_wait|hold_and_wait|$two||both|0|0|live|WaitersAreServed
unplug_keeps_hold|unplug_keeps_hold|\"iphone\"||both|1|0|live|AbsentIsReleased
"
OLDIFS=$IFS
IFS='
'
for check in $checks; do
  IFS='|' read -r name mutation phones emus wanting faults moves rules expected <<CHECK
$check
CHECK
  IFS=$OLDIFS
  if tlc_wanted "$name" "$expected" "$@"; then
    {
      echo "CONSTANTS"
      echo "    Runs = {\"r1\", \"r2\"}"
      echo "    Phones = {$phones}"
      echo "    Emus = {$emus}"
      echo "    Wanting = \"$wanting\""
      echo "    MaxFaults = $faults"
      echo "    MaxMoves = $moves"
      echo "    Mutation = \"$mutation\""
      echo "SPECIFICATION Spec"
      if [ "$expected" = pass ]; then
        echo "INVARIANTS"
        for rule in $safety; do echo "    $rule"; done
        echo "PROPERTIES"
        echo "    SwitchArrivesWithPhones"
        [ -z "$emus" ] || echo "    HeldEmulatorIsKept"
        if [ "$rules" = live ]; then
          # TLC refuses a property over an empty set as a tautology.
          if [ -n "$phones" ]; then liveness=$phone_liveness; else liveness=$emulator_liveness; fi
          for rule in $liveness; do echo "    $rule"; done
        fi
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
