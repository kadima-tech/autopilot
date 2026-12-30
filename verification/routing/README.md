# Job routing model (TLA+)

A TLC-checked model of which device a waiting job gets: needs, guesses, turns
between kinds of work, and hosts that make devices. CI runs every check below
on each pull request (`Formal models`, [`../README.md`](../README.md)).

```sh
verification/routing/check.sh                 # every check
verification/routing/check.sh one_turn        # one check
verification/routing/check.sh --list          # the checks and what each must give
```

## What the code has

| Part of the model | In the code |
|---|---|
| Static devices, needs (`Has`, `Place`) | yes: `placement.rs` `Fleet::mismatch`, `workstream_grant.rs` `refusal` and `clear` |
| Oldest first within a kind, kinds in turn on each device (`Overtakes`, `ItsTurn`, `NextTurn`) | yes: `dispatch.rs` `claimant`, `worker_hub.rs` `turn` |
| With ranking on, a job goes to another free device than the one whose turn it was (`PlaceElsewhere`, `Ranked`) | yes: `dispatch.rs` `grant_one` and `is_for_older` |
| Guesses are dropped when no free device meets them (`DropGuess`) | yes: `Fleet::settle_guesses` |
| A job nothing can run is told so (`Tell`) | yes: `Fleet::waits_for`, `dispatch.rs` `explain` |
| Made devices: quota, warm reuse, eviction (`Create`, `Evict`, `Destroyed`, `OwedRoom`) | yes: `made_devices.rs` `share_out` decides, `create` checks the quota again under a lock, `give_way` and `gone` are `Evict` and `Destroyed`; `dispatch.rs` `provide` and `is_owed` |
| At most so many made devices with macOS (`GuestLimit`, `GuestsFull`, `NoRoom`) | yes: `made_devices.rs` `Room::is_full_of`, `fits` and `spare_for`, with the limit of each driver in `crates/contracts/src/made_devices.rs` |
| The phone on a cable (`plugged`, `PhoneHost`) | yes: `domain/phones.rs` keeps what the worker sees, and `Fleet::lacks` asks for a phone on the computer itself |

A made device in the code serves one workstream, where the model lets every job
whose needs it meets reuse it. So a job finds fewer warm devices than here and
nothing else changes: one of another workstream is a device it cannot use, and
an idle one still gives way to the oldest job that needs its room. Emulators
and simulators take room on the same host and give way by the same rule.

## The checks

Results with TLC `2026.12.16` (the pinned jar), 14 cores:

| Check | What is broken | Result |
|---|---|---|
| `safety` | nothing: seven runs, all needs | pass: 973,008 states, 29 s |
| `liveness-scarce`, `liveness-quota` | nothing: a scarce device; a full host | pass: 1,212 and 12,954 states |
| `safety-guesses`, `liveness-guesses` | nothing: one guess nobody meets, one only the Mac meets | pass: 16,776 and 256 states |
| `safety-phone`, `liveness-phone` | nothing: an iPhone on the Mac, unplugged up to twice | pass: 45,648 and 5,856 states |
| `safety-turns`, `liveness-turns` | nothing: runs and chat turns share two devices | pass: 1,334 and 152 states |
| `safety-guests`, `liveness-guests` | nothing: a host with room for two devices, of which one may run macOS | pass: 37,296 and 7,146 states |
| `safety-ranked-turns`, `liveness-ranked-turns`, `liveness-ranked-turns-made` | nothing: the same with ranking on; and with a device that is made | pass: 1,380, 158 and 2,124 states |
| `one_turn` | the kinds take turns over all devices together, as dispatch did | breaks `SatisfiableIsPlaced` in 10 steps |
| `fleet_check` | needs are checked against any device, not the one that gets the job | breaks `NeedsMet` in 3 steps |
| `phone_anywhere` | a job that needs the iPhone goes to a device with no link to it | breaks `NeedsMet` in 3 steps |
| `ranked_past_older` | ranking gives a job a device out of turn while an older job that fits it waits | breaks `SatisfiableIsPlaced` in 11 to 17 steps |
| `newest_first` | no priority by age on a scarce device | breaks `SatisfiableIsPlaced` in 7 steps |
| `younger_takes_room` | a younger job keeps reusing the warm device whose room an older job needs | breaks `SatisfiableIsPlaced` in 7 steps |
| `warm_blocks` | an idle warm device is never evicted | breaks `SatisfiableIsPlaced` in 10 steps |
| `guests_uncounted` | a host makes another macOS device because it has room for a device | breaks `GuestLimitRespected` in 3 steps |
| `guests_never_yield` | an idle macOS device gives way only when the host has no room for any device | breaks `SatisfiableIsPlaced` in 9 steps |
| `quota_counts_ready` | devices being made or destroyed do not count | breaks `QuotaRespected` in 3 steps |
| `guesses_block` | a guess no free device meets blocks the job | breaks `GuessesNeverBlock` in 3 steps |
| `silent_wait` | a job nothing can run is not told so | breaks `UnplaceableIsSaid` in 3 steps |

`one_turn` is why the turn is kept per device. With one shared turn, grants on
the box can keep moving it so that the Mac is always asked for a chat turn
when it comes free, and the run that only the Mac can take waits for ever.

`ranked_past_older` is the same hunger with ranking on, and TLC found it in the
first draft of the rule. The Mac is due a run, and the oldest one can only run
there. The box, due a chat turn, asks for one, and ranking gives it to the Mac.
Meanwhile the box takes a run and is due a chat turn again, so the same happens
each time both are free. Had the Mac been due a chat turn, its turn would never
have come round either, as the box's is the one that is spent. Out of its turn
a device therefore takes no job while an older one that fits it waits. The rule
looks at older work of every kind, so it does not lean on there being two here.

## The rules

| Rule | In plain words |
|---|---|
| `NeedsMet` | A job runs on a device that itself meets its needs. |
| `OneJobPerSlot` | A slot holds one job. |
| `QuotaRespected` | A host never has more devices than it has room for, counting those it is making or removing. |
| `GuestLimitRespected` | A Mac never has more macOS devices than Apple lets it run. |
| `SatisfiableIsPlaced` | A job whose needs some device can meet is placed in the end. |
| `GuessesNeverBlock` | A job with a guessed need is placed in the end, whatever was guessed. |
| `UnplaceableIsSaid` | A job nothing can run is told so. |

## Assumptions and what it leaves out

- **Jobs finish.** One that never does holds its device.
- **What a device has is one fact.** `Has` never changes half way. In the code
  a computer's capabilities and drivers are two rows, so its hello writes them
  in one transaction and `fleet` reads them in one snapshot. Before, a pass
  could combine two hellos and make a device on a host that never said it
  could. `no_device_is_made_from_half_of_what_a_computer_says`
  (`apps/server/tests/made_devices.rs`) holds the code to this.
- **No free device is passed over for ever**: a dispatch pass ends only when
  no computer with a free slot has a job it fits.
- **One slot per device, two kinds of work.** The code has several slots and
  five kinds; they take turns the same way.
- **A guess stays dropped.** The code decides afresh on every pass, so a guess
  counts again when a computer that meets it connects or has a free slot.
- **Which device among several that fit** is left open. Without ranking a device
  gets only what it asks for in its turn. With it (`Ranked`,
  `AUTOPILOT_PLACEMENT=ranked`) a job may go to any free device it fits, under
  the rule above, so the checks hold for every order of preference: load,
  checkout and spare slots are not in the model.
- **With ranking on the code allows less than the model**: it places the oldest
  job that any free device asks for, where the model lets any such job go first.
- **A claim always goes through here.** In the code one may not, and dispatch
  leaves that computer out for the rest of the pass. With ranking on, a run whose
  workspace is still being prepared is left out everywhere until the next pass,
  which starts when that is done or five seconds later. No turn is spent.
- **A device with several free slots** may take a job out of turn while fewer
  older jobs that fit wait than it has free slots. With one slot, as here, that
  is none.
- **A run that is moving to a device** ([`../switch`](../switch/README.md))
  holds a slot there from the moment it is picked. Here that is a placed job.
- **An Android phone may be used from another computer** when none with such a
  phone has the rest of what the job needs. The model has only the iPhone,
  which has no such way out.
- **An emulator or simulator a computer can make counts as there**, up to the
  limit of three. To this model it is a phone that is never unplugged; making it
  and waiting for one are in [`../attached`](../attached/README.md).
- **Left out:** leases, crashes and disconnects ([`../leases`](../leases/README.md)),
  computers that go offline, accounts, and workstreams tied to one computer
  (a need only that computer meets).

## Pin

At `9f5b26b5`, `made_devices.rs` has one more built-in template, for Firecracker
machines. They count toward the host's three like other made devices with Linux, and
`share_out`, `create` and `give_way` are as they were, so no step here changed.
