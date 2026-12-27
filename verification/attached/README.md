# Attached device model (TLA+)

A TLC-checked model of phones, emulators and simulators that runs take turns
with: who may use one, what ends that, that a run's installs are gone before the
next run gets it, and that a computer never has more emulators than the limit. CI
runs every check below on each pull request (`Formal models`,
[`../README.md`](../README.md)).

```sh
verification/attached/check.sh                       # every check
verification/attached/check.sh free_before_closed    # one check
verification/attached/check.sh --list                # the checks and what each must give
```

The control plane's view (`avail`, `hold`) and what is really so (`plug`,
`open`, `apps`) are separate variables: every interesting failure is a moment
where the two differ, because a computer was cut off or a cable was pulled.

## Where it is in the code

The control plane's part is `apps/server/src/domain/device_holds.rs`, the
computer's part `apps/worker/src/phones`.

| Model action | Code |
|---|---|
| `Queue`, `Attach`, `MyTurn` | `device_holds.rs` `attach` and `line`: all the phones a run wants or none, oldest first; an older run whose phone is not there keeps nobody waiting |
| `Open` | `orders` (`phones.holds`, `open: true`), then `holds.rs` `open`, which shows the phone in the run's own adb address (`relay.rs`) |
| `Detach` | `device_holds.rs` `detach`, and `free_idle` when another run waits |
| `Reachable` from another computer | the phone's computer opens and closes the access as for its own runs; `far.rs` and `way.rs` only lead the run's `adb` there, over a link ([`../reach`](../reach/README.md)) |
| `Install` | `relay.rs` for plain `adb`, `verbs.rs` for `ap device install`; `holds.rs` `starts` and `ended` write down what is new on the phone |
| `Closed` | `holds.rs` `close` cuts every connection, then the report says `closed`; `device_holds.rs` `note_access` makes the hold `cleaning` |
| `Clean` | `holds.rs` `clean`, then the report says `cleaned`; only that deletes the hold |
| `Unplug`, `PlugIn`, `SeeGone` | `android.rs` and `apple.rs` `watch`, `phones.report` |
| `GraceEnds` | `settle`: 3 minutes away, or 10 after a restart the run asked for |
| `SeePlugged` | `phones.rs` `reported` and `settle`: an iPhone on another Mac is taken from a run that cannot reach it there; the new orders close and clean first |
| `HostLost`, `HostTimeout`, `HostBack`, `LeaseExpires`, `Recover` | the lease table, in more detail in [`../leases`](../leases/README.md); `settle` ends the holds of a lease that ended |
| `StartSwitch`, `CommitSwitch`, `AbortSwitch` | `env_switch.rs` `choose` with `device_holds.rs` `claim`; `lease_fence.rs` `move_lease` with `arrive`; `settle` drops a claim whose switch is over |
| `Make`, `RoomIsPromised` | `line` decides who gets a new one, and `turns` writes its record while the computer has fewer than `MAX_MADE`; an older run's come first |
| `HostMakes`, and `PlugIn` of an emulator | the list in `phones.holds`; `made.rs` writes its own record, then makes it, starts it again when it is off, and reports it |
| `Evict` | `line` picks the one unused longest that nobody has and no older run is about to get; `turns` marks it `removing` |
| `Reset` | `device_holds.rs` `reset`, behind the button in Settings |
| `HostDeletes` | `made.rs` `unmake` deletes what the list no longer has; `forget_deleted` drops the record once a report no longer names it |

## The checks

Two runs and two computers. An iPhone (used only from its own Mac) and a Pixel
(used from anywhere), or a simulator and an Android emulator with the same
difference. Results with TLC `2026.12.16` (the pinned jar), 14 cores, some with two others running:

| Check | What is broken | Result |
|---|---|---|
| `safety-phones` | nothing: both runs want both phones, three faults, two switches | pass: 12,284,182 states, 46 s |
| `safety-mixed` | nothing: one run wants both, the other only the Pixel | pass: 14,747,075 states, 55 s |
| `safety-emulators` | nothing: two emulators, two faults, two switches or removals | pass: 8,205,138 states, 130 s |
| `safety-emulators-mixed` | nothing: the same, one run wants only the Android emulator | pass: 7,352,650 states, 119 s |
| `liveness-phones` | nothing: one fault, one switch | pass: 81,640 states, 34 s |
| `liveness-phones-unplugged` | nothing: two faults, no switch | pass: 356,480 states, 188 s |
| `liveness-mixed` | nothing: one run wants both, the other only the Pixel; one fault, one switch | pass: 95,650 states, 40 s |
| `liveness-mixed-unplugged` | nothing: the same with two faults and no switch | pass: 346,414 states, 313 s |
| `liveness-emulators` | nothing: two emulators, one fault, one switch or removal | pass: 347,578 states, 297 s |
| `liveness-one-emulator` | nothing: one emulator, two faults, one switch or removal | pass: 221,572 states, 71 s |
| `safety-limit` | nothing: two emulators and room for one, both runs want both | pass: 3,355,152 states, 49 s |
| `safety-limit-one-each` | nothing: room for one, and each run wants another one | pass: 2,961,610 states, 36 s |
| `liveness-limit` | nothing: the same, no faults | pass: 726 states, 2 s |
| `reaches_phone_by_switch` | nothing: a run that switches to the iPhone's Mac and uses it must be reachable | breaks `NeverDrivesAfterSwitch` in 5 steps |
| `reaches_emulator_reuse` | nothing: a second run on the same emulator must be reachable | breaks `NeverReused` in 32 steps |
| `free_before_closed` | a phone is given on before its computer closed the last access | breaks `OneDriver` in 8 steps |
| `free_before_closed-emulator` | the same for a reused emulator | breaks `OneDriver` in 12 steps |
| `offer_before_reconcile` | a returning computer offers its phones before it closes old access | breaks `OneDriver` in 15 steps |
| `lease_end_keeps_hold` | a lease ends without ending its holds | breaks `HoldHasOwner` in 5 steps |
| `abort_keeps_claim` | an aborted switch leaves its phone claimed | breaks `HoldHasOwner` in 4 steps |
| `replug_keeps_hold` | an iPhone moved to another Mac stays with a run that cannot reach it | breaks `HeldIsReachable` in 7 steps |
| `no_cleanup` | a phone is given on with the last run's installs on it | breaks `OnlyHoldersInstalls` in 11 steps |
| `clean_before_close` | the computer cleans first and closes the access after | breaks `OnlyHoldersInstalls` in 12 steps |
| `offer_uncleaned` | a phone that comes back is offered without cleaning it | breaks `OnlyHoldersInstalls` in 13 steps |
| `crashed_stays_dirty` | an emulator that died before it was cleaned is not started again | breaks `EmulatorsAreCleaned` in 14 steps |
| `remove_held` | an emulator is removed while a run has it | breaks `HeldEmulatorIsKept` in 7 steps |
| `over_limit` | an emulator is made without looking at how many there are | breaks `LimitKept` in 5 steps |
| `steal_room` | an emulator that has to make room for an older run is given to a younger one | breaks `RoomIsMade` in 12 steps |
| `forget_before_gone` | the control plane forgets an emulator before its computer deleted it | breaks `EmulatorHasRecord` in 5 steps |
| `forget_on_loss` | the record of an emulator on a lost computer is deleted | breaks `EmulatorHasRecord` in 6 steps |
| `commit_without_phone` | a switch commits though its phone went away | breaks `SwitchArrivesWithPhones` in 7 steps |
| `hold_and_wait` | a run takes phones one by one and waits while it holds some | breaks `WaitersAreServed` in 10 steps |
| `unplug_keeps_hold` | a phone that stays away stays with its run | breaks `AbsentIsReleased` in 9 steps |

## The rules

| Rule | In plain words |
|---|---|
| `OneDriver` | At most one run can really use a phone, cut-off computers included. |
| `OnlyHolderDrives` | On a phone the control plane offers, only its holder has access. |
| `HoldHasOwner` | A hold belongs to a live lease, a claim to an open switch. |
| `HeldIsReachable` | Whoever holds a phone that is there can reach it. |
| `OnlyHoldersInstalls` | A phone on offer carries no installs but its holder's. |
| `EmulatorHasRecord`, `HeldEmulatorIsKept` | An emulator that exists is known, and is never removed under a run. |
| `LimitKept` | A computer never has more emulators than the limit, by the records and in fact. |
| `RoomIsMade` | A run gets its emulator also when another has to make room for it. |
| `SwitchArrivesWithPhones` | A run that moved for a phone has it when it arrives. |
| `WaitersAreServed` | A run in line gets its phones while they are within reach. |
| `AbsentIsReleased` | A phone that stays away does not stay with a run. |
| `ClosingEnds` | A hold that ends does end, once the phone is there. |
| `PhonesAreCleaned`, `EmulatorsAreCleaned` | What a run installed goes: on a phone, once it is there to be cleaned. |

`reaches_phone_by_switch` and `reaches_emulator_reuse` are not rules. They must
break: they show that the checks above do reach a run that moved to an iPhone
and used it, and a second run on the same emulator.

## Assumptions and what it leaves out

- **Cleaning succeeds in the end.** The code tries again every 20 seconds and
  asks the user after three failures; until then nobody gets the phone.
- **An agent gives a phone back in the end**, unless it is away. The code
  takes it after 10 idle minutes when another run waits.
- **A run in line keeps asking.** In the code a run that has not asked for 5
  minutes loses its place, so an agent that gave up holds nobody back.
- **Only what goes through the run's adb address or `ap device` is seen.** An
  agent that goes around it on purpose is not modelled, nor is an app
  installed on an iPhone with Xcode's own tools.
- **An app that was there before stays**, also when the run installed over it.
- **An emulator that is deleted is off at once.** The code stops it first and
  reports it gone after; a run that had it was already cut off.
- **Left out:** the permission to use a phone, locked phones, changed settings,
  which of several fitting phones a run gets, and turning an unused emulator
  off (it is turned on again before a run gets it).

## Pin

At `1dfd5444`, `lease_fence.rs` also ends the lease of a run without progress
for an hour (`park_stuck`). To a phone that is a run that ended, which gives
up its phones as before, so no step here changed.

At `2b72ac05`, the query for a run's last progress in `lease_fence.rs` moved into a
function that review turns share. It reads the same, so no step here changed.

At `e805779e`, `lease_fence.rs` ends a lapsed lease in the transaction that interrupts
its run. `move_lease` is unchanged, so no step here changed.

At `8e8b6c42`, `lease_fence.rs` has a function that locks the workstreams with a run on a
device. It writes nothing, so no step here changed.

At `0a5c1c3c`, `env_switch.rs` picks a computer in another order when ranking decides
and records more about it. What it does with a phone is unchanged, so no step here
changed.
