---------------------------- MODULE RunLifecycle ----------------------------
(***************************************************************************)
(* Expected behaviour of one Autopilot run in the TARGET architecture:     *)
(* approval, a fenced lease on a device, the harness's turn, platform-     *)
(* owned push and PR, on-demand VMs bound to the lease, and recovery after *)
(* disconnects and crashes.                                                *)
(*                                                                         *)
(* It reuses the vocabulary of crates/contracts/src/domain.rs RunStatus     *)
(* (pending_approval, queued, leased, running, paused, stalled,            *)
(* recovering, completed, failed, cancelled) and the fencing rules of      *)
(* verification/leases/WorkerLease.tla, and adds what that model leaves    *)
(* out: approval, pause, user retry, PR idempotency and VM lifecycle.      *)
(*                                                                         *)
(* Mutation re-introduces one known-bad design so every rule is shown to   *)
(* be able to fail (see check.sh and README.md).                           *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, LeaseHolder

CONSTANTS Workers, VMs, MaxRecoveries, MaxFaults, Mutation

Mutations == {"none",
              "no_fence",              \* the server applies a worker's report without comparing the epoch
              "complete_without_push", \* a worker reports success before its branch is pushed
              "platform_fails",        \* running out of recoveries fails the run instead of stalling it
              "no_pr_idempotency",     \* a retried "open PR" creates a second pull request
              "vm_unfenced",           \* a VM can be started by a worker whose lease is no longer live
              "no_vm_reaper",          \* VMs are never stopped when their lease ends
              "adopt_any"}             \* a reconnecting worker keeps its lease, whichever process it is
ASSUME Mutation \in Mutations

NoWorker == "none"
Terminal == {"completed", "failed", "cancelled"}
NeedsUser == {"pending_approval", "stalled", "paused"}
States == {"pending_approval", "queued", "leased", "running", "paused",
           "stalled", "recovering"} \cup Terminal

VARIABLES
    runSt,        \* the run row's status
    epoch,        \* the highest lease epoch granted so far
    lease,        \* the current lease: [e, w, inc, active]
    recoveries,   \* automatic re-leases since the last user action
    alive,        \* worker process is up
    inc,          \* worker process incarnation (a restart is a new one)
    conn,         \* worker socket: "up" / "down"
    holds,        \* epoch the worker process is executing (0 = none)
    outcome,      \* harness result the worker has not reported yet
    pushed,       \* epochs whose work reached refs/autopilot/runs/<run>
    prs,          \* pull requests created for this run
    prKeys,       \* idempotency keys the forge adapter has seen
    vm,           \* v -> [st |-> "up"/"down", owner |-> epoch]
    faults,       \* disconnects + crashes + pauses used (bounds the model)
    endedBy,      \* ghost: who moved the run to a terminal state
    staleApplied, \* ghost: a write from a non-current epoch was applied
    staleVM       \* ghost: a VM was started without a live lease

vars == <<runSt, epoch, lease, recoveries, alive, inc, conn, holds, outcome,
          pushed, prs, prKeys, vm, faults, endedBy, staleApplied, staleVM>>

Init ==
    /\ runSt = "pending_approval"
    /\ epoch = 0
    /\ lease = [e |-> 0, w |-> NoWorker, inc |-> 0, active |-> FALSE]
    /\ recoveries = 0
    /\ alive = [w \in Workers |-> TRUE]
    /\ inc = [w \in Workers |-> 1]
    /\ conn = [w \in Workers |-> "up"]
    /\ holds = [w \in Workers |-> 0]
    /\ outcome = [w \in Workers |-> "none"]
    /\ pushed = {}
    /\ prs = 0
    /\ prKeys = {}
    /\ vm = [v \in VMs |-> [st |-> "down", owner |-> 0]]
    /\ faults = 0
    /\ endedBy = "nobody"
    /\ staleApplied = FALSE
    /\ staleVM = FALSE

(* The fence: the conditional UPDATE ... WHERE epoch = $e AND active. *)
TrulyFenced(w) ==
    /\ lease.active
    /\ lease.w = w
    /\ lease.e = holds[w]
    /\ holds[w] # 0
Fenced(w) == IF Mutation = "no_fence" THEN holds[w] # 0 ELSE TrulyFenced(w)

EndLease == lease' = [lease EXCEPT !.active = FALSE]

(* Requeue, or after MaxRecoveries wait for the user: the platform never  *)
(* ends a run itself.                                                      *)
Interrupt ==
    /\ EndLease
    /\ IF recoveries < MaxRecoveries
         THEN /\ runSt' = "recovering"
              /\ recoveries' = recoveries + 1
              /\ UNCHANGED endedBy
         ELSE /\ runSt' = IF Mutation = "platform_fails" THEN "failed" ELSE "stalled"
              /\ endedBy' = IF Mutation = "platform_fails" THEN "platform" ELSE endedBy
              /\ UNCHANGED recoveries

---------------------------------------------------------------------------
(* User and approval *)

Approve ==
    /\ runSt = "pending_approval"
    /\ runSt' = "queued"
    /\ UNCHANGED <<epoch, lease, recoveries, alive, inc, conn, holds, outcome, pushed,
                   prs, prKeys, vm, faults, endedBy, staleApplied, staleVM>>

UserCancel ==
    /\ runSt \notin Terminal
    /\ runSt' = "cancelled"
    /\ endedBy' = "user"
    /\ EndLease
    /\ UNCHANGED <<epoch, recoveries, alive, inc, conn, holds, outcome, pushed,
                   prs, prKeys, vm, faults, staleApplied, staleVM>>

UserRetry ==
    /\ runSt \in {"stalled", "paused"}
    /\ runSt' = "queued"
    /\ recoveries' = 0
    /\ UNCHANGED <<epoch, lease, alive, inc, conn, holds, outcome, pushed,
                   prs, prKeys, vm, faults, endedBy, staleApplied, staleVM>>

(* A usage limit or the user pauses a running turn; the lease ends. *)
Pause ==
    /\ faults < MaxFaults
    /\ runSt = "running"
    /\ runSt' = "paused"
    /\ EndLease
    /\ faults' = faults + 1
    /\ UNCHANGED <<epoch, recoveries, alive, inc, conn, holds, outcome, pushed,
                   prs, prKeys, vm, endedBy, staleApplied, staleVM>>

---------------------------------------------------------------------------
(* Scheduling: the server grants a fenced lease to a connected device. *)

Grant(w) ==
    /\ runSt \in {"queued", "recovering"}
    /\ ~lease.active
    /\ alive[w] /\ conn[w] = "up" /\ holds[w] = 0
    /\ epoch' = epoch + 1
    /\ lease' = [e |-> epoch + 1, w |-> w, inc |-> inc[w], active |-> TRUE]
    /\ runSt' = "leased"
    /\ holds' = [holds EXCEPT ![w] = epoch + 1]
    /\ outcome' = [outcome EXCEPT ![w] = "none"]
    /\ UNCHANGED <<recoveries, alive, inc, conn, pushed, prs, prKeys, vm, faults,
                   endedBy, staleApplied, staleVM>>

Start(w) ==
    /\ runSt = "leased"
    /\ conn[w] = "up"
    /\ TrulyFenced(w)
    /\ runSt' = "running"
    /\ UNCHANGED <<epoch, lease, recoveries, alive, inc, conn, holds, outcome, pushed,
                   prs, prKeys, vm, faults, endedBy, staleApplied, staleVM>>

---------------------------------------------------------------------------
(* The harness's turn on the device *)

(* Push to the run's ref with a lease-scoped token; a stale token is refused. *)
Push(w) ==
    /\ alive[w] /\ conn[w] = "up"
    /\ holds[w] # 0
    /\ holds[w] \notin pushed
    /\ Fenced(w)
    /\ pushed' = pushed \cup {holds[w]}
    /\ staleApplied' = (staleApplied \/ ~TrulyFenced(w))
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, alive, inc, conn, holds, outcome,
                   prs, prKeys, vm, faults, endedBy, staleVM>>

Finish(w, res) ==
    /\ alive[w]
    /\ holds[w] # 0
    /\ outcome[w] = "none"
    /\ (res = "completed" /\ Mutation # "complete_without_push") => holds[w] \in pushed
    /\ outcome' = [outcome EXCEPT ![w] = res]
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, alive, inc, conn, holds, pushed,
                   prs, prKeys, vm, faults, endedBy, staleApplied, staleVM>>

(* complete/fail: the fence and the end of the lease are one transaction. *)
Report(w) ==
    /\ alive[w] /\ conn[w] = "up"
    /\ outcome[w] # "none"
    /\ IF Fenced(w) /\ runSt \in {"leased", "running"}
         THEN /\ runSt' = outcome[w]
              /\ endedBy' = "harness"
              /\ EndLease
              /\ staleApplied' = (staleApplied \/ ~TrulyFenced(w))
         ELSE UNCHANGED <<runSt, endedBy, lease, staleApplied>>
    /\ holds' = [holds EXCEPT ![w] = 0]
    /\ outcome' = [outcome EXCEPT ![w] = "none"]
    /\ UNCHANGED <<epoch, recoveries, alive, inc, conn, pushed, prs, prKeys, vm,
                   faults, staleVM>>

(* On hello or heartbeat the server tells a worker its epoch is stale. *)
StopStale(w) ==
    /\ alive[w] /\ conn[w] = "up"
    /\ holds[w] # 0
    /\ ~TrulyFenced(w)
    /\ outcome[w] = "none"
    /\ holds' = [holds EXCEPT ![w] = 0]
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, alive, inc, conn, outcome, pushed,
                   prs, prKeys, vm, faults, endedBy, staleApplied, staleVM>>

---------------------------------------------------------------------------
(* Faults *)

Disconnect(w) ==
    /\ faults < MaxFaults
    /\ alive[w] /\ conn[w] = "up"
    /\ conn' = [conn EXCEPT ![w] = "down"]
    /\ faults' = faults + 1
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, alive, inc, holds, outcome, pushed,
                   prs, prKeys, vm, endedBy, staleApplied, staleVM>>

(* hello: the server keeps the worker's lease only if this process holds  *)
(* it (adopt): the same incarnation, running that epoch. A lease from a    *)
(* previous incarnation is interrupted (LeaseHolder).                      *)
Adopts(w) == lease.inc = inc[w] /\ holds[w] = lease.e

Reconnect(w) ==
    /\ alive[w] /\ conn[w] = "down"
    /\ conn' = [conn EXCEPT ![w] = "up"]
    /\ IF lease.active /\ lease.w = w /\ Mutation # "adopt_any" /\ ~Adopts(w)
         THEN Interrupt
         ELSE UNCHANGED <<runSt, lease, recoveries, endedBy>>
    /\ UNCHANGED <<epoch, alive, inc, holds, outcome, pushed,
                   prs, prKeys, vm, faults, staleApplied, staleVM>>

Crash(w) ==
    /\ faults < MaxFaults
    /\ alive[w]
    /\ alive' = [alive EXCEPT ![w] = FALSE]
    /\ conn' = [conn EXCEPT ![w] = "down"]
    /\ holds' = [holds EXCEPT ![w] = 0]
    /\ outcome' = [outcome EXCEPT ![w] = "none"]
    /\ faults' = faults + 1
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, inc, pushed, prs, prKeys, vm,
                   endedBy, staleApplied, staleVM>>

Restart(w) ==
    /\ ~alive[w]
    /\ alive' = [alive EXCEPT ![w] = TRUE]
    /\ inc' = [inc EXCEPT ![w] = @ + 1]
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, conn, holds, outcome, pushed,
                   prs, prKeys, vm, faults, endedBy, staleApplied, staleVM>>

(* The lease lapses only while its holder is gone. *)
Expire ==
    /\ lease.active
    /\ (~alive[lease.w] \/ conn[lease.w] = "down")
    /\ Interrupt
    /\ UNCHANGED <<epoch, alive, inc, conn, holds, outcome, pushed, prs, prKeys, vm,
                   faults, staleApplied, staleVM>>

---------------------------------------------------------------------------
(* Platform-owned hand-off: one PR per run, keyed by the run id. *)

OpenPR ==
    /\ runSt = "completed"
    /\ prs < 2
    /\ \/ "run" \notin prKeys
       \/ Mutation = "no_pr_idempotency" /\ prs = 1
    /\ prs' = prs + 1
    /\ prKeys' = prKeys \cup {"run"}
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, alive, inc, conn, holds, outcome,
                   pushed, vm, faults, endedBy, staleApplied, staleVM>>

---------------------------------------------------------------------------
(* On-demand VMs, provisioned through the platform with the lease token. *)

StartVM(w, v) ==
    /\ alive[w] /\ conn[w] = "up"
    /\ vm[v].st = "down"
    /\ IF Mutation = "vm_unfenced" THEN holds[w] # 0 ELSE TrulyFenced(w)
    /\ vm' = [vm EXCEPT ![v] = [st |-> "up", owner |-> holds[w]]]
    /\ staleVM' = (staleVM \/ ~TrulyFenced(w))
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, alive, inc, conn, holds, outcome,
                   pushed, prs, prKeys, faults, endedBy, staleApplied>>

OrphanVM(v) == vm[v].st = "up" /\ ~(lease.active /\ lease.e = vm[v].owner)

ReapVM(v) ==
    /\ Mutation # "no_vm_reaper"
    /\ OrphanVM(v)
    /\ vm' = [vm EXCEPT ![v] = [st |-> "down", owner |-> 0]]
    /\ UNCHANGED <<runSt, epoch, lease, recoveries, alive, inc, conn, holds, outcome,
                   pushed, prs, prKeys, faults, endedBy, staleApplied, staleVM>>

---------------------------------------------------------------------------

Next ==
    \/ Approve \/ UserCancel \/ UserRetry \/ Pause \/ Expire \/ OpenPR
    \/ \E w \in Workers :
          \/ Grant(w) \/ Start(w) \/ Push(w) \/ Report(w) \/ StopStale(w)
          \/ Disconnect(w) \/ Reconnect(w) \/ Crash(w) \/ Restart(w)
          \/ \E res \in {"completed", "failed"} : Finish(w, res)
          \/ \E v \in VMs : StartVM(w, v)
    \/ \E v \in VMs : ReapVM(v)

(* Weak fairness on the platform's own steps and on fault recovery. The    *)
(* user (Approve, Cancel, Retry) and the harness (Push, Finish) get none:  *)
(* the model must not assume either acts.                                  *)
Fairness ==
    /\ WF_vars(\E w \in Workers : Grant(w))
    /\ WF_vars(Expire)
    /\ WF_vars(OpenPR)
    /\ \A w \in Workers :
          /\ WF_vars(Start(w)) /\ WF_vars(Report(w)) /\ WF_vars(StopStale(w))
          /\ WF_vars(Reconnect(w)) /\ WF_vars(Restart(w))
    /\ \A v \in VMs : WF_vars(ReapVM(v))

Spec == Init /\ [][Next]_vars /\ Fairness

---------------------------------------------------------------------------
(* Safety *)

TypeOK ==
    /\ runSt \in States
    /\ lease.w \in Workers \cup {NoWorker}
    /\ holds \in [Workers -> 0..epoch]
    /\ inc \in [Workers -> Nat]
    /\ prs \in 0..2

LeaseMatchesStatus == lease.active <=> runSt \in {"leased", "running"}

(* A restarted worker never keeps its previous process's lease. *)
ReconnectKeepsOnlyOwnLease ==
    AdoptsOnlyItsOwnLease(IF lease.active THEN {lease} ELSE {},
                          LAMBDA l : l.w, LAMBDA l : l.inc, LAMBDA w : inc[w],
                          LAMBDA w : alive[w] /\ conn[w] = "up")

LiveLeaseIsHeld ==
    (lease.active /\ alive[lease.w] /\ conn[lease.w] = "up")
        => holds[lease.w] = lease.e

StaleWritesRejected == ~staleApplied

CompletedWorkIsPushed == runSt = "completed" => lease.e \in pushed

OnlyUserOrHarnessEndsARun ==
    /\ runSt = "cancelled" => endedBy = "user"
    /\ runSt \in {"completed", "failed"} => endedBy = "harness"

AtMostOnePR == prs <= 1 /\ (prs = 1 => runSt = "completed")

VMsNeedALiveLease == ~staleVM

TerminalIsFinal == [][(runSt \in Terminal) => (runSt' = runSt)]_vars

---------------------------------------------------------------------------
(* Liveness *)

(* A queued run on a fleet that recovers from its faults is always picked up. *)
QueuedIsLeased == runSt \in {"queued", "recovering"} ~> runSt \notin {"queued", "recovering"}

(* Every completed run ends up with exactly one PR. *)
CompletedGetsPR == runSt = "completed" ~> prs = 1

(* No VM outlives its lease. *)
NoOrphanVMs == \A v \in VMs : OrphanVM(v) ~> vm[v].st = "down"

(* A finished run leaves no worker executing it. *)
WorkersLetGo == runSt \in Terminal ~> \A w \in Workers : holds[w] = 0

=============================================================================
