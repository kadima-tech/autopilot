----------------------------- MODULE ReachLinks -----------------------------
(***************************************************************************)
(* Reach: a run uses another computer without moving there. Its lease      *)
(* stays where it is. Each `ap device exec`, `shell`, `cp` or `forward`    *)
(* opens a LINK, a connection between the two computers that the server    *)
(* relays and that names the lease it was opened for. What it starts on    *)
(* the far computer must end with the link, and the link with the lease,   *)
(* also when the far computer is cut off or its worker dies.               *)
(*                                                                         *)
(* The server's part is apps/server/src/domain/reach.rs, the far           *)
(* computer's part apps/worker/src/reach.rs, the connection itself         *)
(* crates/reach. README.md says how each action maps to them.              *)
(*                                                                         *)
(* A link is a lease holder like a worker process: it extends LeaseHolder. *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, LeaseHolder

CONSTANTS MaxEpoch, MaxLinks, MaxFaults, Mutation

Mutations == {"none",
              "link_outlives_lease",  \* the server leaves a link open when its lease ends
              "no_silence_limit",     \* a computer that is cut off keeps its commands running
              "old_links_stay",       \* a computer takes a link of a new lease before it ended the old one's
              "link_resumes",         \* a restarted worker carries on with its previous process's links
              "orphans_stay",         \* a worker that dies leaves its commands running
              "ended_lease_links"}    \* the server opens a link for a lease that ended
ASSUME Mutation \in Mutations

Ids == 1..MaxLinks
Far == "far"

VARIABLES
    lease,   \* the run's lease: [ep, live]
    up,      \* the far computer is connected to the server
    dead,    \* its worker process died and has not started again
    inc,     \* the incarnation of that process
    links,   \* the server's view, link -> [st, ep, inc]; st: new, open, over. A link is opened once
    served,  \* the links the far process serves
    cmds,    \* what really runs on the far computer for the run: [link, ep]
    faults
vars == <<lease, up, dead, inc, links, served, cmds, faults>>

Init ==
    /\ lease = [ep |-> 1, live |-> TRUE]
    /\ up = TRUE /\ dead = FALSE /\ inc = 1
    /\ links = [i \in Ids |-> [st |-> "new", ep |-> 0, inc |-> 0]]
    /\ served = {} /\ cmds = {}
    /\ faults = 0

Current(i) == lease.live /\ links[i].ep = lease.ep

(***************************************************************************)
(* The far computer first ends what an older lease of the run still has    *)
(* there, then takes the link.                                             *)
(***************************************************************************)
Open(i) ==
    /\ links[i].st = "new" /\ up
    /\ lease.live \/ Mutation = "ended_lease_links"
    /\ links' = [links EXCEPT ![i] = [st |-> "open", ep |-> lease.ep, inc |-> inc]]
    /\ LET stay == IF Mutation = "old_links_stay" THEN served ELSE {j \in served : links[j].ep = lease.ep}
       IN  /\ served' = stay \cup {i}
           /\ cmds' = {c \in cmds : c.link \in stay}
    /\ UNCHANGED <<lease, up, dead, inc, faults>>

Start(i) ==
    /\ up /\ i \in served /\ links[i].st = "open"
    /\ cmds' = cmds \cup {[link |-> i, ep |-> links[i].ep]}
    /\ UNCHANGED <<lease, up, dead, inc, links, served, faults>>

Finish(c) ==
    /\ c \in cmds
    /\ cmds' = cmds \ {c}
    /\ UNCHANGED <<lease, up, dead, inc, links, served, faults>>

LeaseEnds ==
    /\ lease.live
    /\ lease' = [lease EXCEPT !.live = FALSE]
    /\ UNCHANGED <<up, dead, inc, links, served, cmds, faults>>

NextLease ==
    /\ ~lease.live /\ lease.ep < MaxEpoch
    /\ lease' = [ep |-> lease.ep + 1, live |-> TRUE]
    /\ UNCHANGED <<up, dead, inc, links, served, cmds, faults>>

(* The server ends a link when its lease ended or an end is silent.        *)
Cut(i) ==
    /\ links[i].st = "open"
    /\ (~Current(i) /\ Mutation # "link_outlives_lease") \/ ~up
    /\ links' = [links EXCEPT ![i].st = "over"]
    /\ UNCHANGED <<lease, up, dead, inc, served, cmds, faults>>

(* What a link started ends with it.                                       *)
Drop(i) ==
    /\ served' = served \ {i}
    /\ cmds' = {c \in cmds : c.link # i}
    /\ UNCHANGED <<lease, up, dead, inc, links, faults>>

SeeEnd(i) == up /\ i \in served /\ links[i].st = "over" /\ Drop(i)

(* Cut off, it hears nothing, so it ends the link itself after a while.    *)
Silence(i) == ~up /\ ~dead /\ i \in served /\ Mutation # "no_silence_limit" /\ Drop(i)

CutOff ==
    /\ up /\ faults < MaxFaults
    /\ up' = FALSE /\ faults' = faults + 1
    /\ UNCHANGED <<lease, dead, inc, links, served, cmds>>

ComesBack ==
    /\ ~up /\ ~dead
    /\ up' = TRUE
    /\ UNCHANGED <<lease, dead, inc, links, served, cmds, faults>>

(* The guard next to each command ends it when the worker's process dies.  *)
Dies ==
    /\ ~dead /\ faults < MaxFaults
    /\ dead' = TRUE /\ up' = FALSE /\ faults' = faults + 1
    /\ cmds' = IF Mutation = "orphans_stay" THEN cmds ELSE {}
    /\ served' = {}
    /\ UNCHANGED <<lease, inc, links>>

Restarts ==
    /\ dead
    /\ dead' = FALSE /\ up' = TRUE /\ inc' = inc + 1
    /\ served' = IF Mutation = "link_resumes" THEN {i \in Ids : links[i].st = "open"} ELSE {}
    /\ UNCHANGED <<lease, links, cmds, faults>>

Next ==
    \/ LeaseEnds \/ NextLease \/ CutOff \/ ComesBack \/ Dies \/ Restarts
    \/ \E i \in Ids : Open(i) \/ Start(i) \/ Cut(i) \/ SeeEnd(i) \/ Silence(i)
    \/ \E c \in cmds : Finish(c)

(* Nothing promises that a command finishes, or that a lost computer comes *)
(* back.                                                                   *)
Fairness == \A i \in Ids : WF_vars(Cut(i)) /\ WF_vars(SeeEnd(i)) /\ WF_vars(Silence(i))
Spec == Init /\ [][Next]_vars /\ Fairness

(***************************************************************************)
(* The rules.                                                              *)
(***************************************************************************)
(* On one computer, a run's old turn never works next to its new one.      *)
OneTurnPerComputer == \A c, d \in cmds : c.ep = d.ep

(* Everything that runs there has a link whose end ends it.                *)
NothingRunsAlone == \A c \in cmds : c.link \in served

(* Only the process that took a link serves it.                            *)
LinksAreNotResumed == AdoptsOnlyItsOwnLease(served, LAMBDA i : Far, LAMBDA i : links[i].inc, LAMBDA h : inc, LAMBDA h : up)

OpensForALiveLease == [][\A i \in Ids : links[i].st = "new" /\ links'[i].st = "open" => lease.live]_vars

(* What a lease started elsewhere ends after it, wherever that is.         *)
Over(e) == lease.ep > e \/ (lease.ep = e /\ ~lease.live)
ReachEndsWithItsLease == \A e \in 1..MaxEpoch : Over(e) ~> ~\E c \in cmds : c.ep = e

(* Must break: a second turn that works on the same computer is reachable. *)
NeverASecondTurn == \A c \in cmds : c.ep = 1

=============================================================================
