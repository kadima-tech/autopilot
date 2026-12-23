-------------------------- MODULE AttachedDevices --------------------------
(***************************************************************************)
(* Phones, emulators and simulators: devices a harness drives but cannot   *)
(* run on. Who may drive one, what ends that, and that a run's installs    *)
(* are gone before the next run gets it. Emulators are kept and reused.    *)
(*                                                                         *)
(* The control plane's part is apps/server/src/domain/device_holds.rs, the *)
(* computer's part apps/worker/src/phones. README.md says how each action  *)
(* maps to them. A run has a                                               *)
(* lease on a computer (EnvSwitch.tla checks that part; here it is one     *)
(* step). Its HOLD on a phone names that lease's epoch. The server decides *)
(* holds; the phone's host opens and closes the access an agent really     *)
(* uses, so the two can disagree while the host is cut off.                *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS Runs, Phones, Emus, Wanting, MaxMade, MaxFaults, MaxMoves, Mutation

Mutations == {"none",
              "free_before_closed",      \* a phone is given on before its host closed the last holder's access
              "offer_before_reconcile",  \* a returning host offers its phones without closing old access first
              "hold_and_wait",           \* a run takes phones one by one and waits while holding some
              "unplug_keeps_hold",       \* an unplugged phone stays held for ever
              "lease_end_keeps_hold",    \* a run's lease ends without ending its holds
              "abort_keeps_claim",       \* an aborted switch leaves its phone claimed
              "replug_keeps_hold",       \* a phone plugged into another host keeps a holder that cannot reach it
              "commit_without_phone",    \* a switch commits though its phone went away
              "forget_on_loss",          \* the server deletes the record of an emulator on a lost host
              "remove_held",             \* an emulator is removed for room while a run holds it
              "over_limit",              \* an emulator is made without looking at how many there are
              "steal_room",              \* an emulator that has to make room for an older run is given to a younger one
              "forget_before_gone",      \* the server deletes the record before the host deleted the emulator
              "no_cleanup",              \* a device is given on with the last run's installs on it
              "clean_before_close",      \* the host cleans first and closes the access after
              "offer_uncleaned",         \* a device that comes back is offered without cleaning it
              "crashed_stays_dirty"}     \* an emulator that died before it was cleaned is not started again
ASSUME Mutation \in Mutations

Hosts == {"mac", "box"}
(* Apple's tools need the phone on the same machine; adb can be relayed.   *)
Colocated == {"iphone", "sim"}
Devs == Phones \cup Emus
Want == IF Wanting = "both" THEN [r \in Runs |-> Devs]
        ELSE IF Wanting = "one" THEN [r \in Runs |-> IF r = "r1" THEN Devs \cap Colocated ELSE Devs \ Colocated]
        ELSE [r \in Runs |-> IF r = "r1" THEN Devs ELSE Devs \ Colocated]

VARIABLES
    conn,    \* host -> connected to the server
    lease,   \* run -> [ep, at, live]
    line,    \* runs waiting for their phones, oldest first
    sw,      \* run -> the host it is switching to, or none
    plug,    \* device -> the host it is really plugged into or running on, or none
    avail,   \* device -> the host the server believes offers it, or none
    hold,    \* device -> [st, by, ep]; st: free, claimed (for a switch), held, closing, cleaning
    open,    \* device -> the <<run, epoch>> pairs whose access is really open
    apps,    \* device -> the <<run, epoch>> pairs whose installs are really on it
    rec,     \* emulator -> the host it was ordered on: the server's record, or none
    order,   \* emulator -> a host still holding the order to make it, or none
    leaving, \* emulators the server wants deleted; their records stay until the host says they are gone
    faults, moves
vars == <<conn, lease, line, sw, plug, avail, hold, open, apps, rec, order, leaving, faults, moves>>
phones == <<plug, avail, hold, open, apps>>
emus == <<rec, order, leaving>>

None == "none"
FreeHold == [st |-> "free", by |-> None, ep |-> 0]
Cleaning == [st |-> "cleaning", by |-> None, ep |-> 0]

Init ==
    /\ conn = [h \in Hosts |-> TRUE]
    /\ lease \in [Runs -> {[ep |-> 1, at |-> h, live |-> TRUE] : h \in Hosts}]
    /\ line = <<>>
    /\ sw = [r \in Runs |-> None]
    /\ plug = [d \in Devs |-> IF d \in Phones THEN "mac" ELSE None]
    /\ avail = plug
    /\ hold = [d \in Devs |-> FreeHold]
    /\ open = [d \in Devs |-> {}]
    /\ apps = [d \in Devs |-> {}]
    /\ rec = [e \in Emus |-> None]
    /\ order = rec
    /\ leaving = {}
    /\ faults = 0 /\ moves = 0

InLine(r) == \E i \in 1..Len(line) : line[i] = r
Pos(r) == CHOOSE i \in 1..Len(line) : line[i] = r
Leave(r) == SelectSeq(line, LAMBDA k : k # r)
Reachable(d, h) == avail[d] # None /\ (d \in Colocated => avail[d] = h)
Holder(d) == <<hold[d].by, hold[d].ep>>
HoldsAny(r) == \E d \in Devs : hold[d].by = r
HasAll(r) == \A d \in Want[r] : hold[d].st = "held" /\ hold[d].by = r
Served(r, h) == \A d \in Want[r] : Reachable(d, h)

(***************************************************************************)
(* Attaching: all the phones a run wants or none, oldest first. An older   *)
(* run whose phone is not there does not keep the others waiting.          *)
(***************************************************************************)
Queue(r) ==
    /\ lease[r].live /\ Want[r] # {} /\ ~InLine(r) /\ ~HoldsAny(r) /\ sw[r] = None
    /\ line' = Append(line, r)
    /\ UNCHANGED <<conn, lease, sw, phones, emus, faults, moves>>

(***************************************************************************)
(* An older run's emulators come first, also into the room there is, and   *)
(* what has to make room for them is not given to a younger run.           *)
(***************************************************************************)
Made(h) == {e \in Emus : rec[e] = h}
Before(k, r) == InLine(k) /\ Pos(k) < Pos(r) /\ lease[k].at = lease[r].at
MayMake(r, e) == InLine(r) /\ e \in Want[r] /\ rec[e] = None /\ ~\E k \in Runs : Before(k, r) /\ \E x \in Want[k] : rec[x] = None
RoomIsPromised(r) == \E k \in Runs :
    /\ InLine(k) /\ Pos(k) < Pos(r) /\ \E x \in Emus : MayMake(k, x)
    /\ Cardinality(Made(lease[k].at)) >= MaxMade
    /\ \E d \in Want[r] \cap Emus : rec[d] = lease[k].at

MyTurn(r) == /\ Mutation = "steal_room" \/ ~RoomIsPromised(r)
             /\ ~\E k \in Runs : InLine(k) /\ Pos(k) < Pos(r) /\ Want[k] \cap Want[r] # {} /\ Served(k, lease[k].at)

Attach(r) ==
    /\ InLine(r) /\ lease[r].live /\ conn[lease[r].at] /\ sw[r] = None
    /\ IF Mutation = "hold_and_wait"
       THEN \E d \in Want[r] :
              /\ hold[d].st = "free" /\ Reachable(d, lease[r].at)
              /\ hold' = [hold EXCEPT ![d] = [st |-> "held", by |-> r, ep |-> lease[r].ep]]
              /\ line' = IF \A x \in Want[r] \ {d} : hold[x].by = r THEN Leave(r) ELSE line
       ELSE /\ MyTurn(r) /\ Served(r, lease[r].at)
            /\ \A d \in Want[r] : hold[d].st = "free"
            /\ hold' = [d \in Devs |-> IF d \in Want[r] THEN [st |-> "held", by |-> r, ep |-> lease[r].ep] ELSE hold[d]]
            /\ line' = Leave(r)
    /\ UNCHANGED <<conn, lease, sw, plug, avail, open, apps, emus, faults, moves>>

(* The phone's host opens the access the agent's tools go through. *)
Open(d) ==
    /\ hold[d].st = "held" /\ avail[d] # None /\ plug[d] = avail[d] /\ conn[avail[d]]
    /\ Holder(d) \notin open[d]
    /\ open' = [open EXCEPT ![d] = @ \cup {Holder(d)}]
    /\ UNCHANGED <<conn, lease, line, sw, plug, avail, hold, apps, emus, faults, moves>>

Ended(d) == IF hold[d].st = "claimed" \/ Mutation = "free_before_closed" THEN FreeHold ELSE [hold[d] EXCEPT !.st = "closing"]
EndHolds(r) == [d \in Devs |-> IF hold[d].by = r THEN Ended(d) ELSE hold[d]]

(* The agent is done, or idle while someone waits. *)
Detach(r) ==
    /\ lease[r].live /\ ~InLine(r) /\ \E d \in Devs : hold[d].by = r /\ hold[d].st = "held"
    /\ hold' = EndHolds(r)
    /\ UNCHANGED <<conn, lease, line, sw, plug, avail, open, apps, emus, faults, moves>>

(* The agent installs its app, through ap or straight through adb.         *)
Install(d, x) ==
    /\ x \in open[d] /\ x \notin apps[d]
    /\ apps' = [apps EXCEPT ![d] = @ \cup {x}]
    /\ UNCHANGED <<conn, lease, line, sw, plug, avail, hold, open, emus, faults, moves>>

(* First the host closes the access, then it removes what was installed.   *)
(* Only its word that both are done frees the device.                      *)
Closed(d) ==
    /\ hold[d].st = (IF Mutation = "clean_before_close" THEN "cleaning" ELSE "closing")
    /\ avail[d] # None /\ conn[avail[d]] /\ plug[d] = avail[d]
    /\ open' = [open EXCEPT ![d] = {}]
    /\ hold' = [hold EXCEPT ![d] = IF Mutation \in {"no_cleanup", "clean_before_close"} THEN FreeHold ELSE Cleaning]
    /\ UNCHANGED <<conn, lease, line, sw, plug, avail, apps, emus, faults, moves>>

Clean(d) ==
    /\ avail[d] # None /\ conn[avail[d]] /\ plug[d] = avail[d]
    /\ IF Mutation = "clean_before_close"
       THEN hold[d].st = "closing" /\ hold' = [hold EXCEPT ![d].st = "cleaning"]
       ELSE hold[d].st = "cleaning" /\ hold' = [hold EXCEPT ![d] = FreeHold]
    /\ apps' = [apps EXCEPT ![d] = {}]
    /\ UNCHANGED <<conn, lease, line, sw, plug, avail, open, emus, faults, moves>>

(***************************************************************************)
(* Cables, and emulators that die or are started again. What is installed  *)
(* stays on the device through all of it.                                  *)
(***************************************************************************)
Unplug(d) ==
    /\ plug[d] # None /\ faults < MaxFaults
    /\ plug' = [plug EXCEPT ![d] = None]
    /\ open' = [open EXCEPT ![d] = {}]
    /\ faults' = faults + 1
    /\ UNCHANGED <<conn, lease, line, sw, avail, hold, apps, emus, moves>>

PlugIn(d, h) ==
    /\ plug[d] = None
    /\ d \in Emus => rec[d] = h /\ order[d] = None /\ Mutation # "crashed_stays_dirty"
    /\ plug' = [plug EXCEPT ![d] = h]
    /\ UNCHANGED <<conn, lease, line, sw, avail, hold, open, apps, emus, faults, moves>>

SeeGone(d) ==
    /\ avail[d] # None /\ conn[avail[d]] /\ plug[d] # avail[d]
    /\ avail' = [avail EXCEPT ![d] = None]
    /\ UNCHANGED <<conn, lease, line, sw, plug, hold, open, apps, emus, faults, moves>>

(* A phone reboots, so its hold outlives a short absence, but not a long    *)
(* one. It is not free yet: what the run installed is still on it.          *)
GraceEnds(d) ==
    /\ Mutation # "unplug_keeps_hold"
    /\ avail[d] = None /\ hold[d].st \in {"held", "claimed"}
    /\ hold' = [hold EXCEPT ![d] = Ended(d)]
    /\ UNCHANGED <<conn, lease, line, sw, plug, avail, open, apps, emus, faults, moves>>

(* A host offers a device after closing every access that is not the        *)
(* current hold's, and after cleaning it unless that hold goes on. A holder *)
(* that cannot reach it there loses it.                                     *)
SeePlugged(d) ==
    LET h == plug[d]
        at == IF hold[d].st = "claimed" THEN sw[hold[d].by] ELSE lease[hold[d].by].at
        keep == /\ hold[d].st \in {"held", "claimed"}
                /\ d \in Colocated /\ Mutation # "replug_keeps_hold" => at = h
    IN  /\ h # None /\ conn[h] /\ avail[d] = None /\ d \notin leaving
        /\ avail' = [avail EXCEPT ![d] = h]
        /\ hold' = [hold EXCEPT ![d] = IF keep THEN @ ELSE IF Mutation = "offer_uncleaned" THEN FreeHold ELSE Cleaning]
        /\ open' = [open EXCEPT ![d] = IF Mutation = "offer_before_reconcile" THEN @
                                       ELSE IF keep THEN @ \cap {Holder(d)} ELSE {}]
        /\ UNCHANGED <<conn, lease, line, sw, plug, apps, emus, faults, moves>>

(***************************************************************************)
(* Hosts and leases. A lost host may be cut off with its agents still      *)
(* working, or its process may have died and taken the access with it.     *)
(***************************************************************************)
HostLost(h, died) ==
    /\ conn[h] /\ faults < MaxFaults
    /\ conn' = [conn EXCEPT ![h] = FALSE]
    /\ open' = [d \in Devs |-> IF died /\ plug[d] = h THEN {} ELSE open[d]]
    /\ faults' = faults + 1
    /\ UNCHANGED <<lease, line, sw, plug, avail, hold, apps, emus, moves>>

HostTimeout(h) ==
    /\ ~conn[h] /\ \E d \in Devs : avail[d] = h \/ (d \in Emus /\ Mutation = "forget_on_loss" /\ rec[d] = h)
    /\ rec' = IF Mutation = "forget_on_loss" THEN [e \in Emus |-> IF rec[e] = h THEN None ELSE rec[e]] ELSE rec
    /\ avail' = [d \in Devs |-> IF avail[d] = h THEN None ELSE avail[d]]
    /\ UNCHANGED <<conn, lease, line, sw, plug, hold, open, apps, order, leaving, faults, moves>>

HostBack(h) ==
    /\ ~conn[h]
    /\ conn' = [conn EXCEPT ![h] = TRUE]
    /\ UNCHANGED <<lease, line, sw, phones, emus, faults, moves>>

LeaseExpires(r) ==
    /\ lease[r].live /\ ~conn[lease[r].at]
    /\ lease' = [lease EXCEPT ![r].live = FALSE]
    /\ hold' = IF Mutation = "lease_end_keeps_hold" THEN hold ELSE EndHolds(r)
    /\ line' = Leave(r)
    /\ sw' = [sw EXCEPT ![r] = None]
    /\ UNCHANGED <<conn, plug, avail, open, apps, emus, faults, moves>>

Recover(r, h) ==
    /\ ~lease[r].live /\ conn[h]
    /\ lease' = [lease EXCEPT ![r] = [ep |-> @.ep + 1, at |-> h, live |-> TRUE]]
    /\ UNCHANGED <<conn, line, sw, phones, emus, faults, moves>>

(***************************************************************************)
(* Switching to a host that has the phone: the phone is claimed for the    *)
(* new epoch before the run moves. A run that switches holds nothing and   *)
(* waits in the same line as everyone else.                                *)
(***************************************************************************)
StartSwitch(r, h) ==
    /\ lease[r].live /\ sw[r] = None /\ moves < MaxMoves /\ h # lease[r].at /\ conn[h] /\ conn[lease[r].at]
    /\ ~HoldsAny(r)
    /\ Want[r] = {} \/ (InLine(r) /\ MyTurn(r))
    /\ \A d \in Want[r] : Reachable(d, h) /\ hold[d].st = "free"
    /\ sw' = [sw EXCEPT ![r] = h]
    /\ hold' = [d \in Devs |-> IF d \in Want[r] THEN [st |-> "claimed", by |-> r, ep |-> lease[r].ep + 1] ELSE hold[d]]
    /\ line' = Leave(r)
    /\ moves' = moves + 1
    /\ UNCHANGED <<conn, lease, plug, avail, open, apps, emus, faults>>

CommitSwitch(r) ==
    /\ sw[r] # None /\ lease[r].live /\ conn[sw[r]]
    /\ Mutation = "commit_without_phone" \/ \A d \in Want[r] : Reachable(d, sw[r]) /\ hold[d].st = "claimed" /\ hold[d].by = r
    /\ lease' = [lease EXCEPT ![r] = [ep |-> @.ep + 1, at |-> sw[r], live |-> TRUE]]
    /\ hold' = [d \in Devs |-> IF hold[d].by = r THEN [hold[d] EXCEPT !.st = "held"] ELSE hold[d]]
    /\ sw' = [sw EXCEPT ![r] = None]
    /\ UNCHANGED <<conn, line, plug, avail, open, apps, emus, faults, moves>>

AbortSwitch(r) ==
    /\ sw[r] # None
    /\ sw' = [sw EXCEPT ![r] = None]
    /\ hold' = IF Mutation = "abort_keeps_claim" THEN hold ELSE EndHolds(r)
    /\ UNCHANGED <<conn, lease, line, plug, avail, open, apps, emus, faults, moves>>

(***************************************************************************)
(* Emulators and simulators: made when a run in line wants one and its     *)
(* host has room, then kept and held like a phone. An order the host       *)
(* already has is carried out even while the host is cut off.              *)
(***************************************************************************)
Make(e) ==
    /\ \E r \in Runs :
          LET h == lease[r].at IN
          /\ MayMake(r, e) /\ conn[h]
          /\ Cardinality(Made(h)) < MaxMade \/ Mutation = "over_limit"
          /\ rec' = [rec EXCEPT ![e] = h]
          /\ order' = [order EXCEPT ![e] = h]
    /\ UNCHANGED <<conn, lease, line, sw, phones, leaving, faults, moves>>

HostMakes(e) ==
    /\ order[e] # None
    /\ plug' = [plug EXCEPT ![e] = order[e]]
    /\ order' = [order EXCEPT ![e] = None]
    /\ UNCHANGED <<conn, lease, line, sw, avail, hold, open, apps, rec, leaving, faults, moves>>

(* From here on the server offers it to nobody. Its record goes last.      *)
Dismiss(e) ==
    /\ rec[e] # None /\ order[e] = None /\ e \notin leaving
    /\ leaving' = leaving \cup {e}
    /\ rec' = IF Mutation = "forget_before_gone" THEN [rec EXCEPT ![e] = None] ELSE rec
    /\ avail' = [avail EXCEPT ![e] = None]
    /\ hold' = [hold EXCEPT ![e] = IF Mutation = "remove_held" THEN @ ELSE FreeHold]
    /\ UNCHANGED <<conn, lease, line, sw, plug, open, apps, order, faults>>

(* The user resets one that no run has, also one that cannot be cleaned.   *)
Reset(e) ==
    /\ moves < MaxMoves
    /\ Mutation = "remove_held" \/ hold[e].st \in {"free", "closing", "cleaning"}
    /\ Dismiss(e)
    /\ moves' = moves + 1

(* One gives way for a run whose host is full: nobody has it, and it is    *)
(* not what that run or an older one is about to get.                      *)
Evict(e) ==
    /\ hold[e].st = "free" /\ avail[e] # None /\ conn[avail[e]] /\ Made(avail[e]) \cap leaving = {}
    /\ \E r \in Runs :
          /\ lease[r].at = avail[e] /\ Cardinality(Made(avail[e])) >= MaxMade
          /\ \E x \in Emus : MayMake(r, x)
          /\ e \notin Want[r] /\ ~\E k \in Runs : InLine(k) /\ Pos(k) < Pos(r) /\ e \in Want[k]
    /\ Dismiss(e)
    /\ UNCHANGED moves

(* The host deletes what the server no longer lists and says so. *)
HostDeletes(e) ==
    /\ e \in leaving
    /\ LET h == IF rec[e] # None THEN rec[e] ELSE plug[e] IN h # None /\ conn[h]
    /\ leaving' = leaving \ {e}
    /\ rec' = [rec EXCEPT ![e] = None]
    /\ plug' = [plug EXCEPT ![e] = None]
    /\ open' = [open EXCEPT ![e] = {}]
    /\ apps' = [apps EXCEPT ![e] = {}]
    /\ UNCHANGED <<conn, lease, line, sw, avail, hold, order, faults, moves>>

Next ==
    \/ \E r \in Runs : Queue(r) \/ Attach(r) \/ Detach(r) \/ LeaseExpires(r) \/ CommitSwitch(r) \/ AbortSwitch(r)
    \/ \E r \in Runs, h \in Hosts : Recover(r, h) \/ StartSwitch(r, h)
    \/ \E d \in Devs : Open(d) \/ Closed(d) \/ Clean(d) \/ (\E x \in open[d] : Install(d, x)) \/ Unplug(d) \/ SeeGone(d) \/ GraceEnds(d) \/ SeePlugged(d) \/ \E h \in Hosts : PlugIn(d, h)
    \/ \E h \in Hosts : HostTimeout(h) \/ HostBack(h) \/ \E died \in BOOLEAN : HostLost(h, died)
    \/ \E e \in Emus : Make(e) \/ HostMakes(e) \/ Reset(e) \/ Evict(e) \/ HostDeletes(e)

(* Lost hosts come back, and the platform starts a dead emulator again. An *)
(* unplugged phone may stay in a drawer, and an agent may wait for it.     *)
Fairness ==
    /\ \A r \in Runs :
          /\ WF_vars(Queue(r)) /\ SF_vars(Attach(r)) /\ WF_vars(LeaseExpires(r))
          /\ WF_vars(Detach(r) /\ \E d \in Devs : hold[d].by = r /\ avail[d] # None)
          /\ WF_vars(CommitSwitch(r) \/ AbortSwitch(r)) /\ WF_vars(\E h \in Hosts : Recover(r, h))
    /\ \A d \in Devs : WF_vars(Closed(d)) /\ WF_vars(Clean(d)) /\ WF_vars(SeeGone(d)) /\ WF_vars(GraceEnds(d)) /\ WF_vars(SeePlugged(d))
    /\ \A h \in Hosts : WF_vars(HostTimeout(h)) /\ WF_vars(HostBack(h))
    /\ \A e \in Emus : WF_vars(Make(e)) /\ WF_vars(HostMakes(e)) /\ WF_vars(Evict(e)) /\ WF_vars(HostDeletes(e)) /\ WF_vars(\E h \in Hosts : PlugIn(e, h))

Spec == Init /\ [][Next]_vars /\ Fairness

(* At most one agent can really drive a phone, cut-off hosts included. *)
OneDriver == \A d \in Devs : Cardinality(open[d]) <= 1
(* On a phone the server offers, only the current holder has access. *)
OnlyHolderDrives == \A d \in Devs : avail[d] # None => open[d] \subseteq {Holder(d)}
(* A hold belongs to a live lease, a claim to an open switch. *)
HoldHasOwner == \A d \in Devs :
    /\ hold[d].st = "held" => lease[hold[d].by].live /\ hold[d].ep = lease[hold[d].by].ep
    /\ hold[d].st = "claimed" => sw[hold[d].by] # None /\ hold[d].ep = lease[hold[d].by].ep + 1
(* Whoever holds a phone that is there can reach it. *)
HeldIsReachable == \A d \in Devs : hold[d].st = "held" /\ avail[d] # None => Reachable(d, lease[hold[d].by].at)
(* An emulator that exists is one the server knows, where it thinks it is. *)
EmulatorHasRecord == \A e \in Emus : plug[e] # None => rec[e] = plug[e]

(* A computer never has more emulators than the limit, and neither do the  *)
(* records.                                                                *)
LimitKept == \A h \in Hosts : Cardinality(Made(h)) <= MaxMade /\ Cardinality({e \in Emus : plug[e] = h}) <= MaxMade

(* A device on offer carries no installs but its holder's: every run finds *)
(* a reused emulator as if no other run had been there.                    *)
OnlyHoldersInstalls == \A d \in Devs :
    avail[d] # None /\ hold[d].st \in {"free", "claimed", "held"} =>
        apps[d] \subseteq (IF hold[d].st = "held" THEN {Holder(d)} ELSE {})

(* The platform never removes an emulator that a run holds. *)
HeldEmulatorIsKept == [][\A e \in Emus : rec[e] # None /\ rec'[e] = None => hold[e].st = "free"]_vars
(* A committed switch lands with every phone it was made for. *)
SwitchArrivesWithPhones == [][\A r \in Runs :
    sw[r] # None /\ lease'[r].ep > lease[r].ep => \A d \in Want[r] : hold'[d].st = "held" /\ hold'[d].by = r]_vars

(* A run in line gets its phones while they are within reach. *)
WaitersAreServed == \A r \in Runs :
    InLine(r) ~> (HasAll(r) \/ ~Served(r, lease[r].at) \/ ~InLine(r))
(* A run gets its emulator also when another has to make room for it. *)
RoomIsMade == \A r \in Runs : InLine(r) ~> (HasAll(r) \/ ~InLine(r))
(* An absent phone does not stay with a run, and a closing hold ends once  *)
(* the phone is there.                                                     *)
Kept(d) == hold[d].st \in {"held", "claimed"}
AbsentIsReleased == \A d \in Devs : (avail[d] = None /\ Kept(d)) ~> (avail[d] # None \/ ~Kept(d))
Ending(d) == hold[d].st \in {"closing", "cleaning"}
ClosingEnds == \A d \in Devs : Ending(d) ~> (~Ending(d) \/ (d \in Phones /\ avail[d] = None))
(* What a run installed goes when its hold is over: always on an emulator, *)
(* and on a phone once it is there to be cleaned.                          *)
Leftover(d) == \E x \in apps[d] : ~(hold[d].st = "held" /\ x = Holder(d))
EmulatorsAreCleaned == \A e \in Emus : Leftover(e) ~> ~Leftover(e)
PhonesAreCleaned == \A d \in Phones : Leftover(d) ~> (~Leftover(d) \/ avail[d] = None)

(* Witness, meant to break: a run started away from the iPhone can switch  *)
(* to its host and drive it there.                                          *)
NeverDrivesAfterSwitch == ~\E r \in Runs :
    faults = 0 /\ moves = 1 /\ lease[r].ep = 2 /\ "iphone" \in Phones /\ open["iphone"] = {<<r, 2>>}
(* Witness, meant to break: with no removals, a second run gets the same   *)
(* emulator after the first has installed on it.                           *)
NeverReused == \A e \in Emus : [](<<"r1", 1>> \in apps[e] => [](<<"r2", 1>> \notin apps[e]))
=============================================================================
