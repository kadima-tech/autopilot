---------------------------- MODULE JobRouting ----------------------------
(***************************************************************************)
(* Which device a waiting job gets, and when a host makes a new one.       *)
(*                                                                         *)
(* The two static devices, needs, guesses, turns between kinds of work and *)
(* what a waiting job is told are the code's (README.md has the map). The  *)
(* made devices (quota, warm reuse, eviction) and the phone are the target *)
(* design, checked here before they are built. WorkerLease.tla follows one *)
(* run through leases and faults; this model has many jobs, no leases, and *)
(* asks only about routing. Jobs come back when they finish, so the queue  *)
(* never dries up.                                                         *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS Jobs,
          Chats,      \* the jobs that are chat turns; the others are runs
          Ephemeral, Quota,
          GuestLimit, \* how many of the made devices may run macOS
          MaxCreateFailures, MaxUnplugs,
          Ranked,     \* ranking may give a job to another device than the one whose turn it was
          Mutation

Mutations == {"none",
              "fleet_check",             \* needs are checked against any device, not the one that gets the job
              "phone_anywhere",          \* a job that needs a phone goes to a device that has no link to it
              "newest_first",            \* a device goes to whichever job asks, not the oldest it fits
              "one_turn",                \* the kinds of work take turns over all devices together, not on each device
              "ranked_past_older",       \* ranking gives a job a device that an older waiting job fits
              "younger_takes_room",      \* a warm device is reused by a younger job while an older one waits for its room (found by TLC)
              "quota_counts_ready",      \* devices being created or destroyed do not count
              "guests_uncounted",        \* a host makes a macOS device whenever it has room for any device
              "guests_never_yield",      \* a device gives way only when the host is full, not when it has its macOS devices
              "warm_blocks",             \* an idle warm device is not evicted for a job that needs the room
              "guesses_block",           \* an inferred need nobody can meet blocks the job
              "silent_wait"}             \* a job nothing can run is not told so
ASSUME Mutation \in Mutations /\ Ranked \in BOOLEAN

(* What each job needs; a guess is a need the platform inferred itself.    *)
JobNeed == [any1 |-> "any", any2 |-> "any", any3 |-> "any", xcode |-> "xcode", vm |-> "vm", sim |-> "sim", android |-> "android",
            gpu |-> "gpu", guess |-> "gpu", maybe |-> "xcode", ios |-> "ios"]
Inferred == {"guess", "maybe"}
Static == {"mac", "box"}
Offers == [mac |-> {"any", "xcode"}, box |-> {"any"}]
Templates == {"vm", "sim", "android"}
(* These two run macOS, of which a Mac may run only so many at once. *)
Guests == {"vm", "sim"}
(* An iPhone on a USB cable can be used only from the machine it is on.    *)
(* Who may drive it, once there, is another model's question.                *)
PhoneHost == "mac"

VARIABLES
    wait,    \* waiting jobs, oldest first
    on,      \* job -> the device it runs on, or none
    need,    \* job -> its need now
    slot,    \* ephemeral id -> [st, tmpl]; st: none, creating, ready, draining
    told,    \* jobs whose user has been told why they wait
    failures,
    plugged, \* the iPhone is plugged in
    unplugs,
    turn     \* static device -> the kind of work its next free slot is for
vars == <<wait, on, need, slot, told, failures, plugged, unplugs, turn>>

Devices == Static \cup Ephemeral
Waiting == {wait[i] : i \in 1..Len(wait)}
Pos(j) == CHOOSE i \in 1..Len(wait) : wait[i] = j
Older(k, j) == k \in Waiting /\ Pos(k) < Pos(j)
Without(j) == SelectSeq(wait, LAMBDA k : k # j)

(* Every order the jobs can have been queued in is a start. *)
Init ==
    /\ wait \in {s \in [1..Cardinality(Jobs) -> Jobs] : \A i, k \in 1..Cardinality(Jobs) : s[i] = s[k] => i = k}
    /\ on = [j \in Jobs |-> "none"]
    /\ need = [j \in Jobs |-> JobNeed[j]]
    /\ slot = [e \in Ephemeral |-> [st |-> "none", tmpl |-> "none"]]
    /\ told = {}
    /\ failures = 0
    /\ plugged = TRUE
    /\ unplugs = 0
    /\ turn = [d \in Static |-> "run"]

Busy(d) == \E j \in Jobs : on[j] = d
Has(d, n) == IF n = "ios" THEN plugged /\ (d = PhoneHost \/ (Mutation = "phone_anywhere" /\ d \in Static))
             ELSE IF d \in Static THEN n \in Offers[d] ELSE slot[d].st = "ready" /\ slot[d].tmpl = n
Satisfiable(n) == IF n = "ios" THEN plugged ELSE n \in Templates \/ \E d \in Static : n \in Offers[d]

Finish(j) ==
    /\ on[j] # "none"
    /\ on' = [on EXCEPT ![j] = "none"]
    /\ wait' = Append(wait, j)
    /\ UNCHANGED <<need, slot, told, failures, plugged, unplugs, turn>>

(* Waiting jobs that need a device nobody has made yet, or is making. *)
NeedsNew(j) ==
    /\ j \in Waiting /\ need[j] \in Templates
    /\ ~\E e \in Ephemeral : slot[e].st \in {"creating", "ready"} /\ slot[e].tmpl = need[j] /\ ~Busy(e)
FirstNeedingNew(j) == NeedsNew(j) /\ ~\E k \in Waiting : Older(k, j) /\ NeedsNew(k)

Real == {e \in Ephemeral : slot[e].st # "none"}
Counted == IF Mutation = "quota_counts_ready" THEN {e \in Ephemeral : slot[e].st = "ready"} ELSE Real

RealGuests == {e \in Real : slot[e].tmpl \in Guests}
GuestsFull(n) == n \in Guests /\ Cardinality(RealGuests) >= GuestLimit
NoRoom(n) == Cardinality(Real) >= Quota \/ (Mutation # "guests_never_yield" /\ GuestsFull(n))

OwedRoom(j) == NeedsNew(j) /\ NoRoom(need[j])

Kind(j) == IF j \in Chats THEN "chat" ELSE "run"
Other(kind) == IF kind = "run" THEN "chat" ELSE "run"
Taker(j, d) == j \in Waiting /\ Has(d, need[j])
(* A free slot goes to the kind of work whose turn it is on that device,   *)
(* if a job of that kind fits it, and else to the other kind.              *)
ItsTurn(j, d) == d \in Static /\ Chats # {} => Kind(j) = turn[d] \/ ~\E k \in Waiting : Kind(k) = turn[d] /\ Taker(k, d)
Overtakes(j, k, d) == Older(k, j) /\ Has(d, need[k]) /\ (d \in Static => Kind(k) = Kind(j))
NextTurn(j, d) ==
    IF Chats = {} \/ d \notin Static THEN turn
    ELSE IF Mutation = "one_turn" THEN [x \in Static |-> Other(Kind(j))]
    ELSE [turn EXCEPT ![d] = Other(Kind(j))]

(* The oldest waiting job of its kind that a device fits gets it: a job    *)
(* that only that device can run is never overtaken for it by its own      *)
(* kind. An older job that waits for room on a full host is owed an        *)
(* ephemeral device's room the same way.                                   *)
Free(d) == ~Busy(d) /\ (d \in Ephemeral => slot[d].st = "ready")
RoomIsOwed(j, d) == Mutation # "younger_takes_room" /\ d \in Ephemeral /\ \E k \in Waiting : Older(k, j) /\ OwedRoom(k)
Claims(j, d) ==
    /\ j \in Waiting /\ Free(d)
    /\ Has(d, need[j]) \/ (Mutation = "fleet_check" /\ \E x \in Devices : Has(x, need[j]))
    /\ ItsTurn(j, d)
    /\ Mutation = "newest_first" \/ ~\E k \in Waiting : Overtakes(j, k, d)
    /\ ~RoomIsOwed(j, d)

Place(j, d) ==
    /\ Claims(j, d)
    /\ on' = [on EXCEPT ![j] = d]
    /\ wait' = Without(j)
    /\ turn' = NextTurn(j, d)
    /\ UNCHANGED <<need, slot, told, failures, plugged, unplugs>>

(* With ranking on, a job that one free device claims may go to another    *)
(* free device it fits, whatever that one is due. Which one ranking        *)
(* prefers is left open. No older job that fits there may be waiting, or   *)
(* work only that device can do could wait for ever. The turn is spent on  *)
(* the device that claimed the job, not on the one that gets it.           *)
PlaceElsewhere(j, from, d) ==
    /\ Ranked /\ Claims(j, from) /\ ~Claims(j, d)
    /\ Free(d) /\ Has(d, need[j]) /\ ~RoomIsOwed(j, d)
    /\ Mutation = "ranked_past_older" \/ ~\E k \in Waiting : Older(k, j) /\ Has(d, need[k])
    /\ on' = [on EXCEPT ![j] = d]
    /\ wait' = Without(j)
    /\ turn' = NextTurn(j, from)
    /\ UNCHANGED <<need, slot, told, failures, plugged, unplugs>>

Create(j, e) ==
    /\ FirstNeedingNew(j) /\ slot[e].st = "none"
    /\ Cardinality(Counted) < Quota
    /\ Mutation = "guests_uncounted" \/ ~GuestsFull(need[j])
    /\ slot' = [slot EXCEPT ![e] = [st |-> "creating", tmpl |-> need[j]]]
    /\ UNCHANGED <<wait, on, need, told, failures, plugged, unplugs, turn>>

Created(e) ==
    /\ slot[e].st = "creating"
    /\ slot' = [slot EXCEPT ![e].st = "ready"]
    /\ UNCHANGED <<wait, on, need, told, failures, plugged, unplugs, turn>>

CreateFails(e) ==
    /\ slot[e].st = "creating" /\ failures < MaxCreateFailures
    /\ failures' = failures + 1
    /\ slot' = [slot EXCEPT ![e] = [st |-> "none", tmpl |-> "none"]]
    /\ UNCHANGED <<wait, on, need, told, plugged, unplugs, turn>>

(* An idle device is kept warm until an older job needs its room. Where    *)
(* only another macOS device is one too many, a macOS device goes.         *)
Evict(j, e) ==
    /\ Mutation # "warm_blocks"
    /\ FirstNeedingNew(j) /\ NoRoom(need[j])
    /\ GuestsFull(need[j]) => slot[e].tmpl \in Guests
    /\ slot[e].st = "ready" /\ ~Busy(e)
    /\ ~\E k \in Waiting : Older(k, j) /\ need[k] = slot[e].tmpl
    /\ slot' = [slot EXCEPT ![e].st = "draining"]
    /\ UNCHANGED <<wait, on, need, told, failures, plugged, unplugs, turn>>

Destroyed(e) ==
    /\ slot[e].st = "draining"
    /\ slot' = [slot EXCEPT ![e] = [st |-> "none", tmpl |-> "none"]]
    /\ UNCHANGED <<wait, on, need, told, failures, plugged, unplugs, turn>>

(* A need the platform guessed and no free device meets becomes a          *)
(* preference: a guess is not worth waiting for a busy device.             *)
DropGuess(j) ==
    /\ Mutation # "guesses_block"
    /\ j \in Waiting /\ j \in Inferred /\ ~\E d \in Devices : ~Busy(d) /\ Has(d, need[j])
    /\ need' = [need EXCEPT ![j] = "any"]
    /\ UNCHANGED <<wait, on, slot, told, failures, plugged, unplugs, turn>>

Tell(j) ==
    /\ Mutation # "silent_wait"
    /\ j \in Waiting /\ j \notin Inferred /\ ~Satisfiable(need[j]) /\ j \notin told
    /\ told' = told \cup {j}
    /\ UNCHANGED <<wait, on, need, slot, failures, plugged, unplugs, turn>>

Unplug ==
    /\ plugged /\ unplugs < MaxUnplugs
    /\ plugged' = FALSE /\ unplugs' = unplugs + 1
    /\ UNCHANGED <<wait, on, need, slot, told, failures, turn>>

(* What was said about a phone that was missing no longer holds. *)
PlugIn ==
    /\ ~plugged /\ plugged' = TRUE
    /\ told' = {j \in told : need[j] # "ios"}
    /\ UNCHANGED <<wait, on, need, slot, failures, unplugs, turn>>

Next ==
    \/ Unplug \/ PlugIn
    \/ \E j \in Jobs : Finish(j) \/ DropGuess(j) \/ Tell(j) \/ \E d \in Devices : Place(j, d) \/ \E from \in Devices : PlaceElsewhere(j, from, d)
    \/ \E e \in Ephemeral : Created(e) \/ CreateFails(e) \/ Destroyed(e) \/ \E j \in Jobs : Create(j, e) \/ Evict(j, e)

(* Jobs are assumed to finish: a job that never does holds its device. A   *)
(* dispatch pass ends only when no free device has a job it fits, so a     *)
(* free device is not passed over for ever.                                *)
Fairness ==
    /\ \A j \in Jobs :
          /\ WF_vars(Finish(j)) /\ WF_vars(DropGuess(j)) /\ WF_vars(Tell(j))
          /\ WF_vars(\E d \in Devices : Place(j, d))
    /\ \A d \in Static : WF_vars(\E j \in Jobs : Place(j, d))
    /\ WF_vars(\E j \in Jobs, e \in Ephemeral : Create(j, e))
    /\ WF_vars(\E j \in Jobs, e \in Ephemeral : Evict(j, e))
    /\ \A e \in Ephemeral : WF_vars(Created(e)) /\ WF_vars(Destroyed(e))

Spec == Init /\ [][Next]_vars /\ Fairness

(* A job runs on a device that itself meets its needs, or is linked to the *)
(* phone it needs. The phone may be unplugged later.                       *)
NeedsMet == \A j \in Jobs : on[j] # "none" => IF need[j] = "ios" THEN on[j] = PhoneHost ELSE Has(on[j], need[j])
(* A device runs one job at a time (one slot each, here). *)
OneJobPerSlot == \A j, k \in Jobs : on[j] = on[k] /\ on[j] # "none" => j = k
(* What a host really has, including what it is making or removing. *)
QuotaRespected == Cardinality(Real) <= Quota
GuestLimitRespected == Cardinality(RealGuests) <= GuestLimit

(* Every queued job whose needs can be met is eventually placed. *)
SatisfiableIsPlaced == \A j \in Jobs : (j \in Waiting /\ Satisfiable(need[j])) ~> (on[j] # "none" \/ ~Satisfiable(need[j]))
(* A guess never keeps a job waiting for ever. *)
GuessesNeverBlock == \A j \in Jobs \cap Inferred : j \in Waiting ~> on[j] # "none"
(* A job nothing can run says so. *)
UnplaceableIsSaid == \A j \in Jobs \ Inferred : (j \in Waiting /\ ~Satisfiable(need[j])) ~> (j \in told \/ Satisfiable(need[j]))
=============================================================================
