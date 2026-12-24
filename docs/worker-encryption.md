# Worker workspaces encrypted at rest

Everything a worker checks out (bare repository caches, worktrees, run
artifacts, delivered credentials, scratch turns) is stored in one encrypted
volume under the worker's data directory, including a Mac acting as a worker.

| Platform | Volume | Needs |
| --- | --- | --- |
| macOS | AES-256 HFS+ sparsebundle (`workspace.vault.sparsebundle`) | `hdiutil` and `ditto` (built in) |
| Linux | gocryptfs directory (`workspace.vault`) | `gocryptfs` and `fusermount` |
| Windows | none: `auto` stores checkouts unencrypted and logs why, `on` refuses to start | BitLocker on the data drive instead ([windows-runtime.md](windows-runtime.md)) |

It is mounted at `<dataDir>/workspace` while the worker runs and unmounted on
SIGINT/SIGTERM. The passphrase is HKDF-SHA256 of the runtime's X25519 device key
(`apps/worker/src/identity.rs`, the key the control plane approves),
so there is no second key store. An approved device unlocks at start with no
prompt. What a worker can read at runtime is unchanged; archiving a workstream
still deletes its worktree (`release_git_worktrees` in `apps/worker/src/workspace.rs`, inside the volume).

## Compaction

Deleting files inside a sparsebundle never shrinks it on the host disk; only
`hdiutil compact` does, and only for band files the filesystem no longer uses
at all. When a worker mounts the volume and finds the sparsebundle has grown
10 GiB since it was last compacted (`workspace.vault.compacted` records the
size), it unmounts it, compacts it and mounts it again before taking leases
(`compact_if_worthwhile` in `apps/worker/src/workspace_vault.rs`). A volume
another worker already mounted is left alone. If compaction fails, the worker
logs why, mounts the volume and carries on; the next start tries again.
gocryptfs needs none: its ciphertext files go when the files do.

On battery power `hdiutil compact` refuses with "Function not implemented"
unless it gets `-batteryallowed`, so the worker passes it. The man page warns
that losing power can damage a single-file sparse image; in a sparsebundle
compaction only removes whole band files that nothing uses.

The volume is HFS+ because `hdiutil compact` gives back almost nothing from an
APFS volume larger than 8 GB. A worker that mounts an APFS volume made by an
older worker moves it to HFS+ (`rebuild`): it deletes the caches a run rebuilds
(directories tagged `CACHEDIR.TAG`, such as Cargo's `target`, plus
`node_modules` and `.pnpm-store`), copies the rest into a new volume with
`ditto`, mounts the new one in its place and only then deletes the old one.
Without room on the disk for the copy plus 2 GiB, it logs how much it needs
and tries again at the next start.

## One worker per data directory

Two workers on one data directory would share this mount, and the first to stop
would unmount it under the other's running agents. So a worker holds an OS lock
on `<dataDir>/worker.lock` (`apps/worker/src/instance_lock.rs`) for its whole
life; a second worker on the same data directory logs why and exits before it
touches the volume. A worker that finds the volume already mounted (left by a
worker that crashed, or one too old to take the lock) uses it and leaves it
mounted when it stops: it only unmounts a volume it mounted itself.

Agent runs carry `AUTOPILOT_INSIDE_RUN=1`. A worker started inside a run (an
agent testing the worker) refuses to fall back to `~/.autopilot/runtimes/<id>`,
this computer's own runtime, and needs its own `DATA_DIR` or
`AUTOPILOT_WORKER_DATA_DIR`.

## Modes (`AUTOPILOT_WORKSPACE_ENCRYPTION`)

- `auto` (default): a fresh data directory is encrypted. A worker that already
  has unencrypted checkouts keeps them and logs how to opt in. Without the
  volume tool, a fresh worker logs a warning and stays unencrypted.
- `on`: encrypt always. Existing checkouts are copied into the volume, worktree
  links are repaired, then the plaintext is removed. Fails if the tool is missing.
- `off`: unencrypted, explicitly. An existing encrypted volume is never bypassed.
- `reset`: recovery, below.

An existing volume that cannot be unlocked is a hard start failure, never a
silent fall back to plaintext.

## Revocation

When the control plane refuses the runtime (`approval.state === "rejected"`) the
worker unmounts and deletes the volume. A revoked device also has no vault key,
so it cannot decrypt credentials.

## Losing the key

There is no recovery key for a checkout. If the device key is lost or replaced
(Keychain reset, new OS install, key file removed), the volume is unreadable and
its data is unrecoverable. A checkout is a cache of the forge, so recovery is:
start the worker once with `AUTOPILOT_WORKSPACE_ENCRYPTION=reset`; it deletes the
old volume, creates one for the new key, and re-clones on the next lease.
Commits that were not yet pushed from that machine are lost. Re-approve the new
key in Settings so the worker receives leases and the vault key again.

Project vault files restored into a worktree (`docs/project-vault.md`) are
plaintext there like the rest of the checkout, so they are covered by this
volume and by nothing else.

Out of scope: the control-plane database and its own data directory, network
transport, and third-party backups. A running, unlocked worker is readable by
its own user; this protects a stolen, returned or decommissioned machine.
