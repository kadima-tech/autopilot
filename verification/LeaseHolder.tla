---------------------------- MODULE LeaseHolder ----------------------------
(***************************************************************************)
(* The rule every kind of lease holder keeps: a worker process today, a    *)
(* device session or a VM next. A holder that comes back (a reconnect, a   *)
(* restart, a resumed session) keeps a lease only if it is the same        *)
(* incarnation the lease was granted to, which is what lease_fence::adopt  *)
(* checks on a worker's hello. A restarted process never carries on under  *)
(* its previous process's lease: that lease is interrupted instead.        *)
(*                                                                         *)
(* A model with lease holders EXTENDS this module, checks the rule as an   *)
(* invariant over its live leases, and has a mutation that keeps any lease *)
(* on reconnect, which must break it (verification/README.md).             *)
(***************************************************************************)

(* Leases       the leases the platform would honour a write under         *)
(* HolderOf(l)  who holds lease l                                          *)
(* GrantedTo(l) the holder incarnation lease l was granted to              *)
(* Current(h)   holder h's incarnation now                                 *)
(* Back(h)      h is connected and its reconnect check has run             *)
AdoptsOnlyItsOwnLease(Leases, HolderOf(_), GrantedTo(_), Current(_), Back(_)) ==
    \A l \in Leases : Back(HolderOf(l)) => GrantedTo(l) = Current(HolderOf(l))

=============================================================================
