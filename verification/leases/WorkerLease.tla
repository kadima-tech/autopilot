---------------------------- MODULE WorkerLease ----------------------------
(***************************************************************************)
(* The lease of one workstream run, between the control plane's lease     *)
(* table and the workers that run it.                                      *)
(*                                                                         *)
(* Code this describes (sync commit and coverage: README.md):              *)
(*   apps/worker/src/lease.rs    run_lease_with: heartbeat ticker, push,   *)
(*                               `complete`, the shutdown that sends none  *)
(*   apps/worker/src/control.rs  handle_lease, hello (incarnation,         *)
(*                               activeLeases), the stale-epoch `error`    *)
(*   apps/server/src/domain/lease_fence.rs   fence_lease,                  *)
(*                               fence_lease_ending, expire, recover,      *)
(*                               adopt, interrupt_lease, interrupt_run,    *)
(*                               open_lease (the insert: epoch, and none   *)
(*                               while the run has an active lease or on a *)
(*                               device that is going), end_with_device    *)
(*   apps/server/src/domain/made_devices.rs  drain_failed, gone            *)
(*   crates/contracts/data/database/migrations.sql                         *)
(*                               leases_one_active_idx, the unique index   *)
(*   apps/server/src/domain/workstream_grant.rs  claim_candidate, grant    *)
(*   apps/server/src/domain/worker_hub.rs    fenced, run_message,          *)
(*                               complete_run (a task of its own)          *)
(*   apps/server/src/domain/run_completion.rs  the run row and its end     *)
(*                               event, written after a slow capture step  *)
(*                                                                         *)
(* One run, a few workers. Each step below is one statement or one         *)
(* uninterrupted piece of code there. interrupt_lease is several commits,  *)
(* so it is a small program (`intr`) that other steps and a crash can      *)
(* interleave. Time is abstract: a lease "lapses" (expires_at <= now())    *)
(* only while nobody renews it.                                            *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC, LeaseHolder

CONSTANTS
    Workers,            \* the runtimes (computers)
    MaxRecoveries,      \* MAX_RUN_RECOVERIES (3 in run_checkpoint.rs; smaller here)
    MaxWorkerRestarts,  \* bound on worker process restarts, per worker
    MaxServerRestarts,  \* bound on control-plane restarts
    MaxDisconnects,     \* bound on dropped sockets, per worker
    Mutation,           \* "none" or a past bug put back (see README.md)
    FixKeyByLease,      \* TRUE: the worker keys its turns by lease (today's code, #931); FALSE: by run, as before
    FixRecoverFinished, \* TRUE: recover finishes a run whose completion was taken (today's code, #930)
    FixInterruptOnce,   \* TRUE: only the caller that moved the lease out of active interrupts the run (today's code, #1044)
    FixInterruptCurrent, \* TRUE: an interruption writes nothing once the run finished or has a later lease (today's code)
    OneActiveIndex,     \* TRUE: the database refuses a second active lease of a run (leases_one_active_idx, today's schema)
    FixGrantChecksDevice, \* TRUE: no lease is granted on a made device that is draining or gone (today's code)
    MaxGone             \* bound on made devices that go away

Mutations == {"none",
              "M1_disconnect_expires",   \* 64c55b9f: a dropped socket stalled its runs
              "M2_adopt_any",            \* 6d7de538: a restarted worker adopted every lease
              "M3_complete_two_steps",   \* b1e15ea2: completing did not end the lease atomically
              "M3b_expire_no_held_guard",\* b1e15ea2: an old lease lapsing interrupted the run
              "M4_shutdown_cancels",     \* 7b6b7085: shutdown completed its runs as cancelled
              "S_fence_ignores_epoch"}   \* sanity: the fence does not compare the epoch

ASSUME Mutation \in Mutations
ASSUME FixKeyByLease \in BOOLEAN /\ FixRecoverFinished \in BOOLEAN /\ FixInterruptOnce \in BOOLEAN
ASSUME FixInterruptCurrent \in BOOLEAN /\ OneActiveIndex \in BOOLEAN /\ FixGrantChecksDevice \in BOOLEAN

Epochs == 1..(MaxRecoveries + 1)
NoEpoch == 0
Results == {"completed", "failed", "cancelled"}
Finished == Results

VARIABLES
    \* --- the control plane (Postgres rows) ---
    lease,       \* epoch -> the `leases` row of that epoch
    run,         \* the run's status: queued, leased, recovering, parked, stalled, completed, failed, cancelled
    recoveries,  \* run_checkpoints.recoveries
    finishing,   \* the spawned complete_run task (memory; a restart loses it)
    intr,        \* each caller's interrupt_lease in progress (memory; a restart loses it)
    \* --- the workers ---
    inc,         \* the worker process's incarnation
    conn,        \* the worker's socket: "up" or "down"
    stopping,    \* shared.stopping: the worker is shutting down
    tasks,       \* epochs whose run_lease_with is running on this worker
    cancelled,   \* epochs whose cancel token was cancelled
    active,      \* shared.active: which turn the worker files under the run's id
    \* --- the sockets (ordered; a disconnect loses what is in flight) ---
    toServer,
    toWorker,
    \* --- bounds ---
    wRestarts, sRestarts, drops,
    gone,        \* the workers whose made device is draining or gone (made_devices.state)
    \* --- ghosts: what the properties look at ---
    accepted,    \* the completion the control plane took, if any
    pushed,      \* epochs whose turn pushed its work to the branch
    ended,       \* epochs whose turn ended normally (not killed with the process)
    harnessFailed,
    staleApplied

server == <<lease, run, recoveries, finishing, intr>>
worker == <<inc, conn, stopping, tasks, cancelled, active>>
net == <<toServer, toWorker>>
bounds == <<wRestarts, sRestarts, drops, gone>>
ghosts == <<accepted, pushed, ended, harnessFailed, staleApplied>>
vars == <<server, worker, net, bounds, ghosts>>

NoLease == [rt |-> "none", inc |-> 0, st |-> "none", lapsed |-> FALSE]

(* Who calls interrupt_lease: the expiry loop, recover at boot, and the    *)
(* adopt of each worker's hello. Each runs one interruption at a time.     *)
Interrupters == {"expire", "recover"} \cup Workers
Idle == [pc |-> "idle", e |-> NoEpoch]
Steps == {"idle", "expire_leases", "checkpoint", "note_requeue", "note_park", "park"}

NoFinish == [e |-> NoEpoch, res |-> "none"]

Hb(e) == [k |-> "heartbeat", e |-> e, res |-> "none"]
Complete(e, res) == [k |-> "complete", e |-> e, res |-> res]
LeaseMsg(e) == [k |-> "lease", e |-> e]
Stale(e) == [k |-> "stale", e |-> e]

Init ==
    /\ lease = [e \in Epochs |-> NoLease]
    /\ run = "queued"
    /\ recoveries = 0
    /\ finishing = NoFinish
    /\ intr = [i \in Interrupters |-> Idle]
    /\ inc = [w \in Workers |-> 1]
    /\ conn = [w \in Workers |-> "up"]
    /\ stopping = [w \in Workers |-> FALSE]
    /\ tasks = [w \in Workers |-> {}]
    /\ cancelled = [w \in Workers |-> {}]
    /\ active = [w \in Workers |-> {}]
    /\ toServer = [w \in Workers |-> <<>>]
    /\ toWorker = [w \in Workers |-> <<>>]
    /\ wRestarts = [w \in Workers |-> 0]
    /\ sRestarts = 0
    /\ drops = [w \in Workers |-> 0]
    /\ gone = {}
    /\ accepted = NoFinish
    /\ pushed = {}
    /\ ended = {}
    /\ harnessFailed = FALSE
    /\ staleApplied = FALSE

ActiveLeases == {e \in Epochs : lease[e].st = "active"}
Granted == {e \in Epochs : lease[e].st /= "none"}
NextEpoch == IF Granted = {} THEN 1 ELSE (CHOOSE m \in Granted : \A e \in Granted : e <= m) + 1

InterruptedLeases == [e \in Epochs |-> IF lease[e].st = "active" THEN [lease[e] EXCEPT !.st = "expired"] ELSE lease[e]]
Interrupting == {i \in Interrupters : intr[i] /= Idle}

(* A caller decides to interrupt the run for the loss of lease e (NoEpoch: *)
(* recover saw none). FixInterruptOnce: adopt expires that one lease and   *)
(* stops if it was no longer active; expire (which ended it already) and   *)
(* recover go straight on.                                                 *)
Interruption(i, e) ==
    [pc |-> IF FixInterruptOnce /\ i \notin Workers THEN "checkpoint" ELSE "expire_leases", e |-> e]
StartInterrupt(i, e) == intr' = [intr EXCEPT ![i] = Interruption(i, e)]
Goto(i, pc) == intr' = [intr EXCEPT ![i] = IF pc = "idle" THEN Idle ELSE [@ EXCEPT !.pc = pc]]

-----------------------------------------------------------------------------
(* The control plane *)

(* dispatch + workstream_grant::claim_candidate / grant: a free slot (one   *)
(* per computer here; a slot counts the runtime's active leases) gets the   *)
(* queued or recovering run, with epoch = max(epoch) + 1.                   *)
(* OneActiveIndex: the insert meets leases_one_active_idx while the run has *)
(* an active lease, `on conflict do nothing` gives no row, and the claim    *)
(* leaves the run as it is (GrantError::Held).                              *)
(* Dispatch chose w from a snapshot, so w can be a made device that began   *)
(* to drain, or went, since. FixGrantChecksDevice: the insert reads the     *)
(* device's row under a lock and gives no row then.                         *)
Grant(w) ==
    /\ run \in {"queued", "recovering"}
    /\ OneActiveIndex => ActiveLeases = {}
    /\ FixGrantChecksDevice => w \notin gone
    /\ conn[w] = "up"
    /\ ~stopping[w]
    /\ ~\E e \in ActiveLeases : lease[e].rt = w
    /\ IF run = "recovering" /\ recoveries >= MaxRecoveries
       THEN /\ run' = "parked"
            /\ UNCHANGED <<lease, recoveries, toWorker>>
       ELSE LET e == NextEpoch IN
            /\ e \in Epochs
            /\ lease' = [lease EXCEPT ![e] = [rt |-> w, inc |-> inc[w], st |-> "active", lapsed |-> FALSE]]
            /\ recoveries' = IF run = "recovering" THEN recoveries + 1 ELSE recoveries
            /\ run' = "leased"
            /\ toWorker' = [toWorker EXCEPT ![w] = Append(@, LeaseMsg(e))]
    /\ UNCHANGED <<finishing, intr, worker, toServer, bounds, ghosts>>

(* fence_lease: id, run, epoch and runtime match, the row is active and    *)
(* unexpired. The model keys leases by epoch, so the epoch is the id.      *)
(* S_fence_ignores_epoch: any current lease of this runtime matches.       *)
FenceTarget(w, e) ==
    IF Mutation = "S_fence_ignores_epoch"
    THEN {f \in ActiveLeases : ~lease[f].lapsed /\ lease[f].rt = w}
    ELSE {f \in {e} : lease[f].st = "active" /\ ~lease[f].lapsed /\ lease[f].rt = w}

(* worker_hub::fenced / run_message, one frame from a worker's socket.     *)
ServerTakesMessage(w) ==
    /\ conn[w] = "up"
    /\ intr[w] = Idle
    /\ toServer[w] /= <<>>
    /\ LET m == Head(toServer[w])
           target == FenceTarget(w, m.e)
       IN
       IF target = {}
       THEN \* stale: nothing is written; the worker is told `stale lease epoch for run …`
            /\ toWorker' = [toWorker EXCEPT ![w] = Append(@, Stale(m.e))]
            /\ UNCHANGED <<lease, run, recoveries, finishing, accepted, staleApplied>>
       ELSE LET f == CHOOSE f \in target : TRUE IN
            /\ staleApplied' = (staleApplied \/ f /= m.e)
            /\ IF m.k = "heartbeat"
               THEN \* renewed (lapsed stays FALSE); note_resumed
                    UNCHANGED <<lease, run, recoveries, finishing, accepted>>
               ELSE \* fence_lease_ending: the lease is completed in the same statement,
                    \* then complete_run runs in a task of its own.
                    /\ lease' = IF Mutation = "M3_complete_two_steps"
                                THEN lease  \* renewed only; ended later by the task
                                ELSE [lease EXCEPT ![f].st = "completed"]
                    /\ finishing' = [e |-> f, res |-> m.res]
                    /\ accepted' = [e |-> f, res |-> m.res]
                    /\ UNCHANGED <<run, recoveries>>
            /\ UNCHANGED toWorker
    /\ toServer' = [toServer EXCEPT ![w] = Tail(@)]
    /\ UNCHANGED <<intr, worker, bounds, pushed, ended, harnessFailed>>

(* run_completion::complete_run, after integrate_pushed and the capture    *)
(* step: the run row and its run.completed / run.failed / run.cancelled.   *)
FinishRun ==
    /\ finishing /= NoFinish
    /\ run' = finishing.res
    /\ lease' = IF Mutation = "M3_complete_two_steps"
                THEN [lease EXCEPT ![finishing.e].st = "completed"]
                ELSE lease
    /\ finishing' = NoFinish
    /\ UNCHANGED <<recoveries, intr, worker, net, bounds, ghosts>>

(* Time passes for a lease nobody renews: its holder's socket is down,     *)
(* its turn is gone, or the process that held it restarted.                *)
InFlight(channel, m) == m \in {channel[i] : i \in 1..Len(channel)}

Lapse(e) ==
    /\ lease[e].st = "active"
    /\ ~lease[e].lapsed
    /\ LET w == lease[e].rt IN
       \/ conn[w] = "down"
       \/ inc[w] /= lease[e].inc
       \/ /\ e \notin tasks[w]
          \* A lease or a `complete` on a live socket arrives in well under
          \* LEASE_TTL (60 s); only a socket that stays down that long loses it.
          /\ ~InFlight(toWorker[w], LeaseMsg(e))
          /\ ~\E res \in Results : InFlight(toServer[w], Complete(e, res))
    /\ lease' = [lease EXCEPT ![e].lapsed = TRUE]
    /\ UNCHANGED <<run, recoveries, finishing, intr, worker, net, bounds, ghosts>>

(* lease_fence::expire: the lapsed row is expired and the run interrupted, *)
(* which FixInterruptCurrent stops for a run that finished or has a later  *)
(* lease. Before, expire itself looked for a newer active lease ("held")   *)
(* or a finished run first. The loop awaits each interruption before it    *)
(* expires again.                                                          *)
Expire(e) ==
    /\ lease[e].st = "active"
    /\ lease[e].lapsed
    /\ intr["expire"] = Idle
    /\ lease' = [lease EXCEPT ![e].st = "expired"]
    /\ LET held == \E f \in Epochs : lease'[f].st = "active"
       IN IF FixInterruptCurrent \/ ((Mutation = "M3b_expire_no_held_guard" \/ ~held) /\ run \notin Finished)
          THEN StartInterrupt("expire", e)
          ELSE UNCHANGED intr
    /\ UNCHANGED <<run, recoveries, finishing, worker, net, bounds, ghosts>>

(* An interruption for the loss of lease e still concerns the run: it has  *)
(* not finished, and no later lease was granted. interrupt_run asks under  *)
(* the workstream's lock, which every writer of the run's status takes.    *)
StillCurrent(e) ==
    FixInterruptCurrent => run \notin Finished /\ (e = NoEpoch \/ \A f \in Granted : f <= e)

(* interrupt_lease / interrupt_run, one statement per step. Today they are *)
(* one transaction; keeping the steps apart allows every order that does   *)
(* and more:                                                               *)
(*   expire_leases  FixInterruptOnce: adopt's interrupt_lease expires the  *)
(*                  lease it saw by id and stops when no row changed.      *)
(*                  Before: every active lease of the run was expired and  *)
(*                  the interruption went on regardless.                   *)
(*   checkpoint     record_run_interruption; recoverable is read here      *)
(*   note_*         append run.interrupted: the projector sets the run     *)
(*                  to recovering, whatever its status, so nothing is      *)
(*                  appended unless StillCurrent                           *)
(*   park           park_run (one transaction): run.stalled unless the run *)
(*                  finished. The requeue update only clears runtime_id,   *)
(*                  which the model does not track.                        *)
InterruptStep(i) ==
    /\ intr[i] /= Idle
    /\ LET e == intr[i].e IN
       CASE intr[i].pc = "expire_leases" /\ FixInterruptOnce ->
              IF lease[e].st = "active"
              THEN /\ lease' = [lease EXCEPT ![e].st = "expired"]
                   /\ Goto(i, "checkpoint")
              ELSE /\ Goto(i, "idle")
                   /\ UNCHANGED lease
         [] intr[i].pc = "expire_leases" ->
              /\ lease' = InterruptedLeases
              /\ Goto(i, "checkpoint")
         [] intr[i].pc = "checkpoint" ->
              /\ Goto(i, IF recoveries < MaxRecoveries THEN "note_requeue" ELSE "note_park")
              /\ UNCHANGED lease
         [] intr[i].pc \in {"note_requeue", "note_park"} /\ ~StillCurrent(e) ->
              /\ Goto(i, "idle")
              /\ UNCHANGED lease
         [] intr[i].pc = "note_requeue" ->
              /\ Goto(i, "idle")
              /\ UNCHANGED lease
         [] intr[i].pc = "note_park" ->
              /\ Goto(i, "park")
              /\ UNCHANGED lease
         [] intr[i].pc = "park" ->
              /\ Goto(i, "idle")
              /\ UNCHANGED lease
    /\ run' = CASE intr[i].pc \in {"note_requeue", "note_park"} /\ StillCurrent(intr[i].e) -> "recovering"
                 [] intr[i].pc = "park" /\ run \notin Finished -> "parked"
                 [] OTHER -> run
    /\ UNCHANGED <<recoveries, finishing, worker, net, bounds, ghosts>>

(* A control-plane restart: every socket and every task in memory (the    *)
(* completion tasks, the interruptions in progress) is gone, wherever it   *)
(* stopped. lease_fence::recover runs before any worker is let in: a       *)
(* leased/running run with an active lease gets a fresh TTL; one without   *)
(* is interrupted.                                                         *)
ServerRestart ==
    /\ sRestarts < MaxServerRestarts
    /\ sRestarts' = sRestarts + 1
    /\ conn' = [w \in Workers |-> "down"]
    /\ toServer' = [w \in Workers |-> <<>>]
    /\ toWorker' = [w \in Workers |-> <<>>]
    /\ finishing' = NoFinish
    /\ LET recovers == run = "leased" /\ ActiveLeases = {}
           finishes == recovers /\ FixRecoverFinished /\ finishing /= NoFinish
       IN /\ lease' = IF run = "leased" /\ ActiveLeases /= {}
                      THEN [e \in Epochs |-> IF lease[e].st = "active" THEN [lease[e] EXCEPT !.lapsed = FALSE] ELSE lease[e]]
                      ELSE lease
          /\ run' = IF finishes THEN finishing.res ELSE run  \* a taken completion is finished, not rerun
          /\ intr' = [i \in Interrupters |-> IF i = "recover" /\ recovers /\ ~finishes
                                              THEN Interruption("recover", NoEpoch)
                                              ELSE Idle]
    /\ UNCHANGED <<recoveries, inc, stopping, tasks, cancelled, active, wRestarts, drops, gone, ghosts>>

(* made_devices::drain_failed and gone: the device's row leaves `ready` and *)
(* end_with_device ends its active lease and interrupts the run, all in one *)
(* transaction. Its worker can stay connected and go on for a while, so     *)
(* nothing changes there: what it still sends is stale.                     *)
DeviceGoes(w) ==
    /\ w \notin gone
    /\ Cardinality(gone) < MaxGone
    /\ gone' = gone \cup {w}
    /\ LET held == {e \in ActiveLeases : lease[e].rt = w}
           current == held /= {} /\ StillCurrent(CHOOSE e \in held : TRUE)
       IN /\ lease' = [e \in Epochs |-> IF e \in held THEN [lease[e] EXCEPT !.st = "expired"] ELSE lease[e]]
          /\ run' = IF ~current THEN run ELSE IF recoveries < MaxRecoveries THEN "recovering" ELSE "parked"
    /\ UNCHANGED <<recoveries, finishing, intr, worker, net, wRestarts, sRestarts, drops, ghosts>>

-----------------------------------------------------------------------------
(* The sockets *)

(* A dropped socket. The worker keeps running its turns; what was in       *)
(* flight is lost. M1_disconnect_expires: the hub also expired the         *)
(* worker's leases and stalled their runs (before 64c55b9f).               *)
Disconnect(w) ==
    /\ conn[w] = "up"
    /\ drops[w] < MaxDisconnects
    /\ drops' = [drops EXCEPT ![w] = @ + 1]
    /\ conn' = [conn EXCEPT ![w] = "down"]
    /\ toServer' = [toServer EXCEPT ![w] = <<>>]
    /\ toWorker' = [toWorker EXCEPT ![w] = <<>>]
    /\ IF Mutation = "M1_disconnect_expires" /\ \E e \in ActiveLeases : lease[e].rt = w
       THEN /\ lease' = [e \in Epochs |-> IF lease[e].st = "active" /\ lease[e].rt = w THEN [lease[e] EXCEPT !.st = "expired"] ELSE lease[e]]
            /\ run' = IF run = "leased" THEN "stalled" ELSE run
       ELSE UNCHANGED <<lease, run>>
    /\ UNCHANGED <<recoveries, finishing, intr, inc, stopping, tasks, cancelled, active, wRestarts, sRestarts, gone, ghosts>>

(* hello, then lease_fence::adopt for this runtime's active leases.        *)
(* adopt: a lease of another incarnation, of a run the worker no longer    *)
(* lists in activeLeases (FixKeyByLease; activeRuns, by run id, before),  *)
(* or one that lapsed while away starts an interruption; the rest are      *)
(* renewed. M2_adopt_any: every unexpired lease is renewed (64c55b9f,      *)
(* before 6d7de538). The worker is live before adopt runs, so dispatch can *)
(* grant it a lease meanwhile; its socket's next frame waits for adopt.    *)
(* Recover finishes before any worker is let in.                           *)
Connect(w) ==
    /\ conn[w] = "down"
    /\ ~stopping[w]
    /\ intr[w] = Idle
    /\ intr["recover"] = Idle
    /\ conn' = [conn EXCEPT ![w] = "up"]
    /\ LET mine == IF run = "leased" THEN {e \in ActiveLeases : lease[e].rt = w} ELSE {}
           \* FixKeyByLease: activeLeases lists leases; before, activeRuns listed run ids.
           listed(e) == IF FixKeyByLease THEN e \in active[w] ELSE active[w] /= {}
           bad(e) == IF Mutation = "M2_adopt_any"
                     THEN lease[e].lapsed
                     ELSE \/ lease[e].inc /= inc[w]
                          \/ ~listed(e)
                          \/ lease[e].lapsed
       IN IF mine = {}
          THEN UNCHANGED <<lease, intr>>
          ELSE LET e == CHOOSE e \in mine : TRUE IN
               IF bad(e) /\ Mutation /= "M2_adopt_any"
               THEN /\ StartInterrupt(w, e)
                    /\ UNCHANGED lease
               ELSE IF bad(e)
               THEN UNCHANGED <<lease, intr>>  \* left to expire
               ELSE /\ lease' = [lease EXCEPT ![e].lapsed = FALSE]
                    /\ UNCHANGED intr
    /\ UNCHANGED <<run, recoveries, finishing, inc, stopping, tasks, cancelled, active, net, bounds, ghosts>>

-----------------------------------------------------------------------------
(* A worker *)

(* control.rs `lease` -> handle_lease: shared.active.insert(lease_id, …).  *)
(* Before FixKeyByLease it was keyed by run id, so it replaced any turn    *)
(* already filed under the same run.                                       *)
WorkerTakesLease(w) ==
    /\ conn[w] = "up"
    /\ toWorker[w] /= <<>>
    /\ Head(toWorker[w]).k = "lease"
    /\ ~stopping[w]
    /\ LET e == Head(toWorker[w]).e IN
       /\ tasks' = [tasks EXCEPT ![w] = @ \cup {e}]
       /\ active' = [active EXCEPT ![w] = IF FixKeyByLease THEN @ \cup {e} ELSE {e}]
    /\ toWorker' = [toWorker EXCEPT ![w] = Tail(@)]
    /\ UNCHANGED <<server, inc, conn, stopping, cancelled, toServer, bounds, ghosts>>

(* control.rs `error` "stale lease epoch for run R": FixKeyByLease (the    *)
(* hub echoes the refused leaseId): only the turn of that lease is         *)
(* cancelled. Before, the message named only the run, and the turn filed  *)
(* under R in shared.active was cancelled.                                 *)
WorkerHearsStale(w) ==
    /\ conn[w] = "up"
    /\ toWorker[w] /= <<>>
    /\ Head(toWorker[w]).k = "stale"
    /\ LET e == Head(toWorker[w]).e
           victims == IF FixKeyByLease THEN {e} \cap tasks[w] ELSE active[w] \cap tasks[w]
       IN cancelled' = [cancelled EXCEPT ![w] = @ \cup victims]
    /\ toWorker' = [toWorker EXCEPT ![w] = Tail(@)]
    /\ UNCHANGED <<server, inc, conn, stopping, tasks, active, toServer, bounds, ghosts>>

(* lease.rs heartbeat ticker. LeaseSink::send drops a message while the    *)
(* socket is down. One queued heartbeat per turn is enough for the model.  *)
Heartbeat(w, e) ==
    /\ e \in tasks[w]
    /\ conn[w] = "up"
    /\ ~InFlight(toServer[w], Hb(e))
    /\ toServer' = [toServer EXCEPT ![w] = Append(@, Hb(e))]
    /\ UNCHANGED <<server, worker, toWorker, bounds, ghosts>>

(* lease.rs run_lease_with, from the harness's end to `complete`: what the *)
(* turn left is pushed (an interrupted turn too), then `complete` is sent; *)
(* handle_lease then removes the lease's entry from shared.active.         *)
TurnEnds(w, e, res) ==
    /\ e \in tasks[w]
    /\ ~stopping[w]
    /\ res \in (IF e \in cancelled[w] THEN {"cancelled"} ELSE {"completed", "failed"})
    /\ pushed' = pushed \cup {e}
    /\ ended' = ended \cup {e}
    /\ harnessFailed' = (harnessFailed \/ res = "failed")
    /\ toServer' = IF conn[w] = "up" THEN [toServer EXCEPT ![w] = Append(@, Complete(e, res))] ELSE toServer
    /\ tasks' = [tasks EXCEPT ![w] = @ \ {e}]
    /\ cancelled' = [cancelled EXCEPT ![w] = @ \ {e}]
    /\ active' = [active EXCEPT ![w] = IF FixKeyByLease THEN @ \ {e} ELSE {}]
    /\ UNCHANGED <<server, inc, conn, stopping, toWorker, bounds, accepted, staleApplied>>

(* main.rs shutdown: shared.stopping is set and the turns are cancelled;   *)
(* each pushes its work and returns without `complete`, so the control    *)
(* plane resumes the run. M4_shutdown_cancels (before 7b6b7085): each sent *)
(* complete(cancelled), and a forge turn's unfinished work was dropped.    *)
Shutdown(w) ==
    /\ ~stopping[w]
    /\ wRestarts[w] < MaxWorkerRestarts
    /\ stopping' = [stopping EXCEPT ![w] = TRUE]
    /\ ended' = ended \cup tasks[w]
    /\ IF Mutation = "M4_shutdown_cancels"
       THEN /\ toServer' = IF conn[w] = "up"
                           THEN [toServer EXCEPT ![w] = @ \o (IF tasks[w] = {} THEN <<>> ELSE <<Complete(CHOOSE e \in tasks[w] : TRUE, "cancelled")>>)]
                           ELSE toServer
            /\ UNCHANGED pushed
       ELSE /\ pushed' = pushed \cup tasks[w]
            /\ UNCHANGED toServer
    /\ tasks' = [tasks EXCEPT ![w] = {}]
    /\ cancelled' = [cancelled EXCEPT ![w] = {}]
    /\ active' = [active EXCEPT ![w] = {}]
    /\ UNCHANGED <<server, inc, conn, toWorker, bounds, accepted, harnessFailed, staleApplied>>

(* The worker process exits (after a shutdown, or a crash) and starts      *)
(* again with a new incarnation and no turns.                              *)
Restart(w) ==
    /\ wRestarts[w] < MaxWorkerRestarts
    /\ wRestarts' = [wRestarts EXCEPT ![w] = @ + 1]
    /\ inc' = [inc EXCEPT ![w] = @ + 1]
    /\ conn' = [conn EXCEPT ![w] = "down"]
    /\ stopping' = [stopping EXCEPT ![w] = FALSE]
    /\ tasks' = [tasks EXCEPT ![w] = {}]
    /\ cancelled' = [cancelled EXCEPT ![w] = {}]
    /\ active' = [active EXCEPT ![w] = {}]
    /\ toServer' = [toServer EXCEPT ![w] = <<>>]
    /\ toWorker' = [toWorker EXCEPT ![w] = <<>>]
    /\ UNCHANGED <<server, sRestarts, drops, gone, ghosts>>

(* Nothing left to do: the run ended or parked and nothing is in flight.   *)
Done ==
    /\ run \in Finished \cup {"parked", "stalled"}
    /\ \A w \in Workers : tasks[w] = {} /\ toServer[w] = <<>> /\ toWorker[w] = <<>>
    /\ finishing = NoFinish
    /\ Interrupting = {}
    /\ UNCHANGED vars

Next ==
    \/ \E w \in Workers : Grant(w)
    \/ \E w \in Workers : ServerTakesMessage(w)
    \/ FinishRun
    \/ \E e \in Epochs : Lapse(e)
    \/ \E e \in Epochs : Expire(e)
    \/ \E i \in Interrupters : InterruptStep(i)
    \/ ServerRestart
    \/ \E w \in Workers : DeviceGoes(w)
    \/ \E w \in Workers : Disconnect(w)
    \/ \E w \in Workers : Connect(w)
    \/ \E w \in Workers : WorkerTakesLease(w)
    \/ \E w \in Workers : WorkerHearsStale(w)
    \/ \E w \in Workers, e \in Epochs : Heartbeat(w, e)
    \/ \E w \in Workers, e \in Epochs, res \in Results : TurnEnds(w, e, res)
    \/ \E w \in Workers : Shutdown(w)
    \/ \E w \in Workers : Restart(w)
    \/ Done

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
(* The rules. Each is one plain sentence in README.md.                     *)

TypeOK ==
    /\ run \in {"queued", "leased", "recovering", "parked", "stalled"} \cup Finished
    /\ \A i \in Interrupters : intr[i].pc \in Steps /\ intr[i].e \in {NoEpoch} \cup Epochs
    /\ \A e \in Epochs : lease[e].st \in {"none", "active", "expired", "completed"}
    /\ \A w \in Workers : conn[w] \in {"up", "down"} /\ tasks[w] \subseteq Epochs
    /\ gone \subseteq Workers

(* The control plane never holds two active leases for one run.            *)
OneActiveLease == Cardinality(ActiveLeases) <= 1

(* A run somebody holds is not offered to anybody else.                    *)
HeldRunNotQueued == ActiveLeases /= {} => run \notin {"queued", "recovering"}

(* No run is held by a device that is draining or gone.                    *)
NoLeaseOnGoneDevice == \A e \in ActiveLeases : lease[e].rt \notin gone

(* A message is only ever applied to the lease it was sent under.          *)
StaleWritesRejected == ~staleApplied

(* Once a completion is taken, the run is never leased or queued again.    *)
CompletedRunNotRerun ==
    accepted /= NoFinish =>
        /\ run \notin {"queued", "recovering"}
        /\ \A e \in Epochs : e > accepted.e => lease[e].st = "none"

(* The platform never ends a run: it is stalled or cancelled by nothing    *)
(* the user did, or failed when its harness did not fail.                  *)
PlatformNeverEndsARun ==
    /\ run \notin {"stalled", "cancelled"}
    /\ run = "failed" => harnessFailed

(* A turn that ended (not one killed with its process) pushed its work.    *)
NoWorkLost == ended \subseteq pushed

(* A worker is back once its hello's adopt has run; until then the hub     *)
(* reads none of its frames.                                               *)
Back(w) == conn[w] = "up" /\ ~stopping[w] /\ intr[w] = Idle
LiveLeases == {e \in ActiveLeases : ~lease[e].lapsed}

(* A restarted worker never keeps its previous process's lease (LeaseHolder). *)
ReconnectKeepsOnlyOwnLease ==
    AdoptsOnlyItsOwnLease(LiveLeases, LAMBDA e : lease[e].rt, LAMBDA e : lease[e].inc, LAMBDA w : inc[w], Back)

(* A live lease on a connected, running worker is one that process is      *)
(* running, about to receive, or has just completed.                       *)
HeldLeaseIsRunning ==
    \A e \in LiveLeases :
        LET w == lease[e].rt IN
        Back(w) =>
            \/ e \in tasks[w]
            \/ InFlight(toWorker[w], LeaseMsg(e))
            \/ \E res \in Results : InFlight(toServer[w], Complete(e, res))

(* The workers are interchangeable; TLC checks one order of each set.     *)
WorkerSymmetry == Permutations(Workers)

(* Keeps channels short; nothing the rules need lies beyond it.            *)
Bounded == \A w \in Workers : Len(toServer[w]) <= 3 /\ Len(toWorker[w]) <= 3

=============================================================================
