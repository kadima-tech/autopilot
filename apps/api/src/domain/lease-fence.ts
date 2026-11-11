/** A write from a lease that no longer holds its turn: wrong lease, epoch or runtime, or expired. */
export class StaleLeaseError extends Error {}
