----------------------------- MODULE EnvSwitch -----------------------------
(***************************************************************************)
(* One run moving between devices: `ap env switch`.                        *)
(*                                                                         *)
(* The control plane's part is apps/server/src/domain/env_switch.rs and    *)
(* lease_fence.rs, the device's part apps/worker/src/handoff.rs and        *)
(* lease.rs. README.md says which parts are ahead of the code (devices a   *)
(* host creates) and how each action maps to it.                           *)
(*                                                                         *)
(* The protocol is make-before-break:                                      *)
(*   request   the run's harness asks for other needs; its lease stays     *)
(*   prepare   a target device is claimed, or created and then claimed     *)
(*   seal      the source stops the harness and sends all of its work as   *)
(*             one package, which the control plane keeps                  *)
(*   commit    one transaction ends the old lease and opens the new one    *)
(*   deliver   the target hears of its lease                               *)
(*   land      the target restores the package, then starts the harness    *)
(*   rollback  any time before commit: the source just carries on          *)
(*                                                                         *)
(* A device is static (a physical machine, a long-lived VM) or ephemeral   *)
(* (created by a host for a run or a switch, destroyed when unclaimed).    *)
(* `row` is what the control plane records; `exists` is what is really     *)
(* there. The two differ while a create is in flight, which is where       *)
(* orphans come from.                                                      *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, LeaseHolder

CONSTANTS
    BaseStatic,     \* static devices that meet the needs "base"
    SpecialStatic,  \* static devices that meet the needs "special"
    Ephemeral,      \* ids for devices a host creates; one is made to fit the needs it is created for
    MaxRecoveries, MaxSwitches, MaxFaults,
    Mutation

Mutations == {"none",
              "no_fence",               \* a push is taken without checking the lease
              "adopt_any",              \* a reconnecting device keeps its lease, whichever process it is
              "commit_before_seal",     \* the lease moves as soon as the target is ready
              "seal_without_push",      \* the source stops, but leaves uncommitted work behind
              "seal_no_switch_id",      \* a seal is matched by lease only, not by switch
              "commit_stale_target",    \* commit trusts the target as it was when it became ready
              "claim_not_transferred",  \* the target stays claimed by the switch, which is over
              "commit_keeps_needs",     \* the run's recorded needs are not updated by the move
              "destroy_without_rescue", \* the reaper destroys a device with unpushed work
              "gone_keeps_lease",       \* a device that is gone frees its id while a lease still names it
              "commit_two_steps",       \* the old lease ends in one transaction, the new one opens in the next
              "commit_ended_lease",     \* commit does not check that the run still holds the lease that asked
              "switch_in_memory",       \* a control plane that restarts has forgotten the switch
              "land_on_target_only",    \* only the switch's own target restores the package, not a later device
              "forget_on_abort",        \* an aborted create is forgotten instead of awaited and destroyed
              "no_reaper",              \* unclaimed devices are never destroyed
              "no_deadline",            \* a switch that cannot finish is never rolled back
              "no_resume"}              \* a sealed source is not told to carry on after a rollback
ASSUME Mutation \in Mutations

Static == BaseStatic \cup SpecialStatic
Devices == Static \cup Ephemeral
None == "none"
Needs == {"base", "special"}
Other(n) == IF n = "base" THEN "special" ELSE "base"
Terminal == {"completed", "failed", "cancelled"}
MaxEpoch == 1 + MaxRecoveries + MaxSwitches
Epochs == 1..MaxEpoch

VARIABLES
    runSt,      \* queued, running, recovering, stalled, completed, cancelled
    needs,      \* what the run's environment must have, as recorded on the run
    epoch,      \* highest lease epoch granted
    lease,      \* epoch -> [d, inc, st]; st: none, active, moved, ended
    recoveries,
    dev,        \* the devices (below)
    claim,      \* device -> none, run, switch: who the control plane keeps it for
    sw,         \* the switch in progress: [st, id, e, want, tgt, tinc]
    switches,   \* switches requested so far (ids)
    out,        \* leases on their way to their device; lost with its connection
    pkg,        \* the work of the last move: [open, on]; open until a device that restored it finishes the run
    forgotten,  \* switches the control plane cannot say the outcome of
    net,        \* seal reports in flight or already taken; at-least-once, any delay
    faults,
    ghost       \* what must never happen: [stale, lost, twice, destroyed]

(* dev[d]:                                                                 *)
(*   row     control plane: none, creating, ready, drain                   *)
(*   fits    the needs it meets                                            *)
(*   cmd     a create command is on its way to the host                    *)
(*   exists  the device and its agent process are really there             *)
(*   conn    its socket is up and its hello has been handled               *)
(*   inc     the agent process's incarnation                               *)
(*   hold    the epoch it is executing (0: none)                           *)
(*   h       its harness: idle, land (restoring a package), run, sealed    *)
(*   sid     the switch it sealed for                                      *)
(*   dirty   its checkout holds work that is nowhere else                  *)
vars == <<runSt, needs, epoch, lease, recoveries, dev, claim, sw, switches, out, pkg, forgotten, net, faults, ghost>>

NoSwitch == [st |-> "idle", id |-> 0, e |-> 0, want |-> "base", tgt |-> None, tinc |-> 0]

Init ==
    /\ runSt = "queued"
    /\ needs = "base"
    /\ epoch = 0
    /\ lease = [e \in Epochs |-> [d |-> None, inc |-> 0, st |-> "none"]]
    /\ recoveries = 0
    /\ dev = [d \in Devices |->
                IF d \in Static
                THEN [row |-> "ready", fits |-> IF d \in BaseStatic THEN "base" ELSE "special", cmd |-> FALSE,
                      exists |-> TRUE, conn |-> TRUE, inc |-> 1, hold |-> 0, h |-> "idle", sid |-> 0, dirty |-> FALSE]
                ELSE [row |-> "none", fits |-> "base", cmd |-> FALSE,
                      exists |-> FALSE, conn |-> FALSE, inc |-> 0, hold |-> 0, h |-> "idle", sid |-> 0, dirty |-> FALSE]]
    /\ claim = [d \in Devices |-> "none"]
    /\ sw = NoSwitch
    /\ switches = 0
    /\ out = {}
    /\ pkg = [open |-> FALSE, on |-> None]
    /\ forgotten = {}
    /\ net = {}
    /\ faults = 0
    /\ ghost = [stale |-> FALSE, lost |-> FALSE, twice |-> FALSE, destroyed |-> FALSE]

Active == {e \in Epochs : lease[e].st = "active"}
LeasedOn(d) == \E e \in Active : lease[e].d = d

(* The fence: id, epoch and device match an active lease. *)
Fenced(d) == dev[d].hold # 0 /\ lease[dev[d].hold].st = "active" /\ lease[dev[d].hold].d = d

(* Claims after the run, or the switch, lets go of its devices. *)
WithoutRun(c) == [d \in Devices |-> IF c[d] = "run" THEN "none" ELSE c[d]]
WithoutSwitch(c) == [d \in Devices |-> IF c[d] = "switch" THEN "none" ELSE c[d]]

(* The run's lease ends without a successor: everything it held is let go. *)
(* A switch in progress is rolled back later, by whoever moves it along.   *)
LetGo ==
    /\ claim' = WithoutRun(claim)
    /\ UNCHANGED sw

Interrupt(e) ==
    /\ lease' = [lease EXCEPT ![e].st = "ended"]
    /\ LetGo
    /\ IF recoveries < MaxRecoveries
       THEN runSt' = "recovering" /\ recoveries' = recoveries + 1
       ELSE runSt' = "stalled" /\ UNCHANGED recoveries

(* A device a job can start on now. *)
Free(d, n) ==
    /\ dev[d].row = "ready" /\ dev[d].conn /\ dev[d].fits = n
    /\ dev[d].hold = 0 /\ ~dev[d].dirty /\ ~LeasedOn(d)

Creatable(d) == d \in Ephemeral /\ dev[d].row = "none" /\ ~dev[d].exists /\ ~dev[d].cmd
Creating(d, n) == [dev EXCEPT ![d].row = "creating", ![d].cmd = TRUE, ![d].fits = n]

-----------------------------------------------------------------------------
(* Placement of the run: an existing device that fits, else a new one.     *)

Place(d) ==
    /\ runSt \in {"queued", "recovering"}
    /\ Active = {}
    /\ claim[d] \in {"none", "run"}
    /\ Free(d, needs)
    /\ epoch' = epoch + 1
    /\ lease' = [lease EXCEPT ![epoch + 1] = [d |-> d, inc |-> dev[d].inc, st |-> "active"]]
    /\ out' = out \cup {epoch + 1}
    /\ claim' = [WithoutRun(claim) EXCEPT ![d] = "run"]
    /\ runSt' = "running"
    /\ UNCHANGED <<needs, recoveries, dev, sw, switches, pkg, forgotten, net, faults, ghost>>

(* The lease reaches its device. It says whether there is a package that   *)
(* this device has not restored yet.                                       *)
MustLand(d) ==
    /\ pkg.open /\ pkg.on # d
    /\ Mutation = "land_on_target_only" => \E e \in Epochs : lease[e].st = "moved" /\ lease[e + 1].d = d

Deliver(e) ==
    /\ e \in out
    /\ out' = out \ {e}
    /\ LET d == lease[e].d IN
       /\ dev[d].conn /\ dev[d].inc = lease[e].inc
       /\ dev' = [dev EXCEPT ![d].hold = e, ![d].h = IF MustLand(d) THEN "land" ELSE "run"]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, pkg, forgotten, net, faults, ghost>>

Land(d) ==
    /\ dev[d].h = "land" /\ dev[d].conn /\ Fenced(d)
    /\ dev' = [dev EXCEPT ![d].h = "run", ![d].dirty = TRUE]
    /\ pkg' = [pkg EXCEPT !.on = d]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, forgotten, net, faults, ghost>>

Provision(d) ==
    /\ runSt \in {"queued", "recovering"}
    /\ \A x \in Devices : claim[x] # "run" /\ ~Free(x, needs)
    /\ Creatable(d)
    /\ dev' = Creating(d, needs)
    /\ claim' = [claim EXCEPT ![d] = "run"]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, sw, switches, out, pkg, forgotten, net, faults, ghost>>

-----------------------------------------------------------------------------
(* Hosts and device agents *)

HostCreates(d) ==
    /\ dev[d].cmd
    /\ dev' = [dev EXCEPT ![d].cmd = FALSE, ![d].exists = TRUE, ![d].inc = @ + 1]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults, ghost>>

HostFailsToCreate(d) ==
    /\ dev[d].cmd
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ dev' = [dev EXCEPT ![d].cmd = FALSE, ![d].row = "none"]
    /\ claim' = [claim EXCEPT ![d] = "none"]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, sw, switches, out, pkg, forgotten, net, ghost>>

(* hello, then adopt: a lease this device holds is kept only by the same   *)
(* process, still executing it (LeaseHolder).                              *)
Connect(d) ==
    /\ dev[d].exists /\ ~dev[d].conn
    /\ dev' = [dev EXCEPT ![d].conn = TRUE, ![d].row = IF @ = "creating" THEN "ready" ELSE @]
    /\ LET other == {e \in Active : lease[e].d = d /\ ~(lease[e].inc = dev[d].inc /\ dev[d].hold = e)}
       IN IF other # {} /\ Mutation # "adopt_any"
          THEN \E e \in other : Interrupt(e)
          ELSE UNCHANGED <<lease, claim, sw, runSt, recoveries>>
    /\ UNCHANGED <<needs, epoch, switches, out, pkg, forgotten, net, faults, ghost>>

Undelivered(d) == {e \in out : lease[e].d # d}

Disconnect(d) ==
    /\ faults < MaxFaults
    /\ dev[d].conn
    /\ faults' = faults + 1
    /\ dev' = [dev EXCEPT ![d].conn = FALSE]
    /\ out' = Undelivered(d)
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, pkg, forgotten, net, ghost>>

(* The control plane restarts: every connection and every message on its   *)
(* way is gone; the run, its leases, the switch and the package are stored.*)
ServerCrash ==
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ dev' = [d \in Devices |-> [dev[d] EXCEPT !.conn = FALSE]]
    /\ out' = {}
    /\ IF Mutation = "switch_in_memory" /\ sw.st # "idle"
       THEN sw' = NoSwitch /\ claim' = WithoutSwitch(claim) /\ forgotten' = forgotten \cup {sw.id}
       ELSE UNCHANGED <<sw, claim, forgotten>>
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, switches, pkg, net, ghost>>

(* A static device keeps its disk; an ephemeral one is gone with its work. *)
Crash(d) ==
    /\ faults < MaxFaults
    /\ dev[d].exists
    /\ faults' = faults + 1
    /\ dev' = [dev EXCEPT ![d].exists = FALSE, ![d].conn = FALSE, ![d].hold = 0, ![d].h = "idle", ![d].sid = 0,
                          ![d].dirty = @ /\ d \in Static]
    /\ out' = Undelivered(d)
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, pkg, forgotten, net, ghost>>

Restart(d) ==
    /\ d \in Static /\ ~dev[d].exists
    /\ dev' = [dev EXCEPT ![d].exists = TRUE, ![d].inc = @ + 1]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults, ghost>>

(* The host's inventory says a recorded device is not there (any more). A  *)
(* lease on it ends in the same step, before its id can name anything else;*)
(* the run need not wait for the lease to lapse.                           *)
NoteGone(d) ==
    /\ d \in Ephemeral /\ dev[d].row # "none" /\ ~dev[d].exists /\ ~dev[d].cmd
    /\ dev' = [dev EXCEPT ![d].row = "none"]
    /\ IF LeasedOn(d) /\ Mutation # "gone_keeps_lease"
       THEN \E e \in Active : lease[e].d = d /\ Interrupt(e)
       ELSE /\ claim' = [claim EXCEPT ![d] = "none"]
            /\ UNCHANGED <<lease, sw, runSt, recoveries>>
    /\ UNCHANGED <<needs, epoch, switches, out, pkg, forgotten, net, faults, ghost>>

(* The lease lapses only while its holder is away. *)
Expire ==
    /\ \E e \in Active : ~(dev[lease[e].d].exists /\ dev[lease[e].d].conn) /\ Interrupt(e)
    /\ UNCHANGED <<needs, epoch, dev, switches, out, pkg, forgotten, net, faults, ghost>>

-----------------------------------------------------------------------------
(* The harness's turn *)

Work(d) ==
    /\ dev[d].h = "run" /\ ~dev[d].dirty
    /\ dev' = [dev EXCEPT ![d].dirty = TRUE]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults, ghost>>

(* A push with the lease's token. *)
Save(d) ==
    /\ dev[d].h = "run" /\ dev[d].conn /\ dev[d].dirty
    /\ Fenced(d) \/ Mutation = "no_fence"
    /\ dev' = [dev EXCEPT ![d].dirty = FALSE]
    /\ ghost' = [ghost EXCEPT !.stale = @ \/ ~Fenced(d)]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults>>

Finish(d) ==
    /\ dev[d].h = "run" /\ dev[d].conn /\ Fenced(d) /\ ~dev[d].dirty
    /\ runSt' = "completed"
    /\ lease' = [lease EXCEPT ![dev[d].hold].st = "ended"]
    /\ LetGo
    /\ dev' = [dev EXCEPT ![d].hold = 0, ![d].h = "idle"]
    /\ ghost' = [ghost EXCEPT !.lost = @ \/ (pkg.open /\ pkg.on # d)]
    /\ pkg' = [pkg EXCEPT !.open = FALSE]
    /\ UNCHANGED <<needs, epoch, recoveries, switches, out, forgotten, net, faults>>

(* A device told its epoch is stale stops the harness; its work stays.     *)
StopStale(d) ==
    /\ dev[d].conn /\ dev[d].hold # 0 /\ ~Fenced(d)
    /\ dev' = [dev EXCEPT ![d].hold = 0, ![d].h = "idle", ![d].sid = 0]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults, ghost>>

(* Work left on a device nobody runs on is pushed to a ref of its own,     *)
(* never to the run's branch, so it needs no lease.                        *)
Rescue(d) ==
    /\ dev[d].conn /\ dev[d].hold = 0 /\ dev[d].dirty
    /\ dev' = [dev EXCEPT ![d].dirty = FALSE]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults, ghost>>

UserCancel ==
    /\ runSt \notin Terminal
    /\ runSt' = "cancelled"
    /\ lease' = [e \in Epochs |-> IF lease[e].st = "active" THEN [lease[e] EXCEPT !.st = "ended"] ELSE lease[e]]
    /\ LetGo
    /\ UNCHANGED <<needs, epoch, recoveries, dev, switches, out, pkg, forgotten, net, faults, ghost>>

-----------------------------------------------------------------------------
(* The switch *)

RequestSwitch(d) ==
    /\ sw.st = "idle" /\ switches < MaxSwitches
    /\ dev[d].h = "run" /\ dev[d].conn /\ Fenced(d)
    /\ switches' = switches + 1
    /\ sw' = [st |-> "preparing", id |-> switches + 1, e |-> dev[d].hold, want |-> Other(needs), tgt |-> None, tinc |-> 0]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, dev, claim, out, pkg, forgotten, net, faults, ghost>>

PickTarget(d) ==
    /\ sw.st = "preparing" /\ sw.tgt = None
    /\ claim[d] = "none"
    /\ \/ Free(d, sw.want) /\ UNCHANGED dev
       \/ Creatable(d) /\ dev' = Creating(d, sw.want)
    /\ claim' = [claim EXCEPT ![d] = "switch"]
    /\ sw' = [sw EXCEPT !.tgt = d]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, switches, out, pkg, forgotten, net, faults, ghost>>

TargetReady ==
    /\ sw.st = "preparing" /\ sw.tgt # None
    /\ claim[sw.tgt] = "switch" /\ dev[sw.tgt].row = "ready" /\ dev[sw.tgt].conn
    /\ sw' = [sw EXCEPT !.st = "ready", !.tinc = dev[sw.tgt].inc]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, dev, claim, switches, out, pkg, forgotten, net, faults, ghost>>

(* The source, told the target is ready: the harness has ended its turn    *)
(* (or is stopped after the grace period), and the branch, a snapshot of   *)
(* what is uncommitted and the session are pushed. Then it reports.        *)
Seal(d) ==
    /\ sw.st = "ready" /\ dev[d].hold = sw.e /\ dev[d].h = "run"
    /\ dev[d].conn /\ Fenced(d)
    /\ dev' = [dev EXCEPT ![d].h = "sealed", ![d].sid = sw.id,
                          ![d].dirty = IF Mutation = "seal_without_push" THEN @ ELSE FALSE]
    /\ net' = net \cup {[id |-> sw.id, e |-> sw.e]}
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, faults, ghost>>

SealArrived ==
    \/ Mutation = "commit_before_seal"
    \/ \E m \in net : m.e = sw.e /\ (m.id = sw.id \/ Mutation = "seal_no_switch_id")

TargetIsTheOneReady == dev[sw.tgt].exists /\ dev[sw.tgt].conn /\ dev[sw.tgt].inc = sw.tinc

(* One transaction: the old lease ends as `moved`, the new one opens under *)
(* the next epoch, the target's claim passes to the run, and the run's     *)
(* needs become what it asked for. The target hears of it afterwards.      *)
Commit ==
    /\ sw.st = "ready" /\ SealArrived
    /\ lease[sw.e].st = "active" \/ (Mutation = "commit_ended_lease" /\ runSt \notin Terminal)
    /\ epoch < MaxEpoch
    /\ TargetIsTheOneReady \/ Mutation = "commit_stale_target"
    /\ LET src == lease[sw.e].d
           t == sw.tgt
           ended == [lease EXCEPT ![sw.e].st = "moved"]
       IN /\ IF Mutation = "commit_two_steps"
             THEN lease' = ended /\ UNCHANGED <<epoch, out>>
             ELSE /\ epoch' = epoch + 1
                  /\ lease' = [ended EXCEPT ![epoch + 1] = [d |-> t, inc |-> sw.tinc, st |-> "active"]]
                  /\ out' = IF TargetIsTheOneReady THEN out \cup {epoch + 1} ELSE out
          /\ claim' = [WithoutRun(claim) EXCEPT ![t] = IF Mutation = "claim_not_transferred" THEN "none" ELSE "run"]
          /\ ghost' = [ghost EXCEPT !.lost = @ \/ dev[src].dirty,
                                    !.twice = @ \/ (dev[src].h = "run" /\ dev[src].hold = sw.e)]
    /\ pkg' = [open |-> TRUE, on |-> None]
    /\ needs' = IF Mutation = "commit_keeps_needs" THEN needs ELSE sw.want
    /\ sw' = NoSwitch
    /\ runSt' = "running"
    /\ UNCHANGED <<recoveries, dev, switches, forgotten, net, faults>>

(* A deadline, a target that failed, or the user: nothing has moved yet,   *)
(* so the run stays where it is, under the lease it has.                   *)
Rollback ==
    /\ sw.st # "idle" /\ Mutation # "no_deadline"
    /\ sw' = NoSwitch
    /\ claim' = WithoutSwitch(claim)
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, dev, switches, out, pkg, forgotten, net, faults, ghost>>

(* A sealed source asks until it hears what came of its switch. If that is *)
(* over and its lease is still live, it resumes the same session and says  *)
(* why it did not move.                                                    *)
Resume(d) ==
    /\ Mutation # "no_resume"
    /\ dev[d].h = "sealed" /\ dev[d].conn /\ Fenced(d)
    /\ ~(sw.st = "ready" /\ sw.id = dev[d].sid)
    /\ dev[d].sid \notin forgotten
    /\ dev' = [dev EXCEPT ![d].h = "run", ![d].sid = 0]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults, ghost>>

-----------------------------------------------------------------------------
(* Teardown *)

Drain(d) ==
    /\ Mutation # "no_reaper"
    /\ d \in Ephemeral /\ dev[d].row \in {"creating", "ready"}
    /\ claim[d] = "none" /\ (Mutation = "claim_not_transferred" \/ ~LeasedOn(d))
    /\ dev' = [dev EXCEPT ![d].row = IF Mutation = "forget_on_abort" /\ dev[d].cmd THEN "none" ELSE "drain"]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults, ghost>>

Destroy(d) ==
    /\ dev[d].row = "drain" /\ dev[d].exists
    /\ dev[d].hold = 0
    /\ ~dev[d].dirty \/ Mutation = "destroy_without_rescue"
    /\ ghost' = [ghost EXCEPT !.destroyed = @ \/ dev[d].dirty]
    /\ dev' = [dev EXCEPT ![d].row = "none", ![d].exists = FALSE, ![d].conn = FALSE, ![d].h = "idle",
                          ![d].sid = 0, ![d].dirty = FALSE]
    /\ UNCHANGED <<runSt, needs, epoch, lease, recoveries, claim, sw, switches, out, pkg, forgotten, net, faults>>

-----------------------------------------------------------------------------

Next ==
    \/ Expire \/ UserCancel \/ ServerCrash \/ TargetReady \/ Commit \/ Rollback
    \/ \E e \in Epochs : Deliver(e)
    \/ \E d \in Devices :
          \/ Land(d) \/ Place(d) \/ Provision(d) \/ PickTarget(d)
          \/ HostCreates(d) \/ HostFailsToCreate(d) \/ NoteGone(d)
          \/ Connect(d) \/ Disconnect(d) \/ Crash(d) \/ Restart(d)
          \/ Work(d) \/ Save(d) \/ Finish(d) \/ StopStale(d) \/ Rescue(d)
          \/ RequestSwitch(d) \/ Seal(d) \/ Resume(d)
          \/ Drain(d) \/ Destroy(d)

(* Weak fairness on the platform's own steps and on fault recovery; none   *)
(* on the user (cancel) or the harness (work, save, finish, request).      *)
Fairness ==
    /\ WF_vars(\E d \in Devices : Place(d))
    /\ WF_vars(\E d \in Devices : Provision(d))
    /\ WF_vars(\E d \in Devices : PickTarget(d))
    /\ WF_vars(Expire) /\ WF_vars(TargetReady) /\ WF_vars(Commit) /\ WF_vars(Rollback)
    /\ WF_vars(\E e \in Epochs : Deliver(e))
    /\ \A d \in Devices :
          /\ WF_vars(Land(d))
          /\ WF_vars(HostCreates(d)) /\ WF_vars(NoteGone(d)) /\ WF_vars(Connect(d)) /\ WF_vars(Restart(d))
          /\ WF_vars(StopStale(d)) /\ WF_vars(Rescue(d)) /\ WF_vars(Seal(d)) /\ WF_vars(Resume(d))
          /\ WF_vars(Drain(d)) /\ WF_vars(Destroy(d))

SafetySpec == Init /\ [][Next]_vars
Spec == SafetySpec /\ Fairness

-----------------------------------------------------------------------------
(* Safety *)

TypeOK ==
    /\ runSt \in {"queued", "running", "recovering", "stalled"} \cup Terminal
    /\ needs \in Needs
    /\ epoch \in 0..MaxEpoch
    /\ \A e \in Epochs : lease[e].st \in {"none", "active", "moved", "ended"}
    /\ \A d \in Devices :
          /\ dev[d].row \in {"none", "creating", "ready", "drain"}
          /\ dev[d].h \in {"idle", "land", "run", "sealed"}
          /\ dev[d].hold \in 0..epoch
          /\ claim[d] \in {"none", "run", "switch"}
    /\ sw.st \in {"idle", "preparing", "ready"}

(* At most one active holder per run, across a switch too. *)
OneActiveHolder == Cardinality(Active) <= 1

LeaseMatchesStatus == Active # {} <=> runSt = "running"

Back(d) == dev[d].exists /\ dev[d].conn

ReconnectKeepsOnlyOwnLease ==
    AdoptsOnlyItsOwnLease(Active, LAMBDA e : lease[e].d, LAMBDA e : lease[e].inc, LAMBDA d : dev[d].inc, Back)

(* or is about to be: its message is on the way. *)
LiveLeaseIsHeld == \A e \in Active : Back(lease[e].d) => dev[lease[e].d].hold = e \/ e \in out

StaleWritesRejected == ~ghost.stale

(* A run never finishes without the work it moved with, and committing     *)
(* leaves neither work behind nor the old harness running.                 *)
SwitchMovesTheWork == ~ghost.lost
SwitchStopsTheOldHarness == ~ghost.twice

(* A leased run is on a device that meets the needs recorded for it.       *)
RunsWhereItFits == \A e \in Active : dev[lease[e].d].fits = needs

(* The control plane never tears a device down under a live lease.         *)
LeasedDeviceIsKept == \A e \in Active : LET d == lease[e].d IN dev[d].exists => dev[d].row = "ready" /\ claim[d] = "run"

(* The platform never destroys work that exists nowhere else.              *)
PlatformDestroysNoWork == ~ghost.destroyed

(* Not a rule: it must BREAK, or the checks above say nothing about moves. *)
NeverMovesTwiceAndCompletes == ~(runSt = "completed" /\ Cardinality({e \in Epochs : lease[e].st = "moved"}) = 2)

-----------------------------------------------------------------------------
(* Liveness *)

(* A switch commits or rolls back. *)
SwitchSettles == sw.st # "idle" ~> sw.st = "idle"

(* A sealed source never waits for ever: the run moved, resumed or ended.  *)
SealedMovesOrResumes == \A d \in Devices : dev[d].h = "sealed" ~> dev[d].h # "sealed"

(* A queued run whose needs can be met is placed. *)
QueuedIsPlaced == runSt \in {"queued", "recovering"} ~> runSt \notin {"queued", "recovering"}

(* A device nobody claims goes away, also when its create was aborted.     *)
Orphan(d) == dev[d].exists /\ claim[d] = "none"
NoOrphanDevice == \A d \in Ephemeral : Orphan(d) ~> ~Orphan(d)

(* A finished run leaves no ephemeral device behind. *)
FinishedLeavesNothing == runSt \in Terminal ~> \A d \in Ephemeral : ~dev[d].exists /\ dev[d].row = "none"

=============================================================================
