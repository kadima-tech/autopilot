# The project vault

A checkout usually needs files its repository does not hold: `.env` files,
local overrides, a development key. The project vault keeps those files for a
project and puts them into every run's checkout, so work started from a ticket
has what the folder on your computer has.

## What is stored

Files, one row per repository and relative path (`project_vault_files`):
ciphertext, size, SHA-256, Unix mode, the computer it was read from, and when
it changed. At most 256 KB per file, 200 files and 4 MB per repository.

A file gets there from a checkout on a computer that runs the app:

- **New project / Add repository.** Choosing a folder scans it. The dialog
  lists what looks like local configuration with its size and why it matched;
  nothing is stored unless it is ticked when the repository is added. Only
  environment files start ticked.
- **Project → Settings → Vault.** "Scan this checkout again" lists the same
  candidates (none ticked), "Replace from this computer" re-reads one stored
  file, and Remove deletes it. A repository with no folder recorded on this
  computer can be given one there.

The scan (`apps/native/shared/src/projects/vault_scan.rs`, the one place the
rules live) looks only at files git does not track, untracked or ignored:

| Matches | Shown as |
| --- | --- |
| `.env`, `.env.*` (not `.env.example`, `.env.sample`, `.env.template`) | environment file |
| `*.local`, `*.local.*` | local override |
| `.npmrc`, `.netrc` | registry or network credentials |
| `*.pem`, `*.key`, `*.p12` | key or certificate |
| `credentials*.json`, `service-account*.json` | credentials file |
| `secrets.*` | secrets file |
| `terraform.tfvars`, `*.auto.tfvars` | Terraform variables |

It skips anything under `node_modules`, `target`, `dist`, `build`, `.git`,
`.next`, `vendor`, virtualenvs and caches, symbolic links, empty files, files
over the size limit (named under the list), and binary files other than keys
and certificates. When more matches than the limits allow, the list says so.

## Who can read it

- The app encrypts each file on the computer that has it, with the install's
  vault key (XChaCha20-Poly1305, as for harness credentials). The associated
  data names the project, the repository and the path, so a ciphertext moved to
  another path or project does not open.
- The control plane stores and forwards ciphertext. It never holds a plaintext
  file or the vault key, and it refuses a path that is absolute, contains `..`,
  or lies inside `.git` or `.autopilot`.
- **Every approved computer and trusted device can decrypt every file**: they
  all hold the vault key. Storing a file is refused until the key is wrapped
  for every approved computer, as for a credential. There are no per-project
  keys.
- **The agent working in a checkout can read the files.** They are ordinary
  files in its worktree. Do not store a secret the agent must not see.
- Plaintext sits in the worktrees of the computers that run the project's
  work. It is encrypted at rest only where the worker's workspace volume is on
  (`docs/worker-encryption.md`).
- Settings shows paths and metadata, never contents, and has no export.

Every change is in the vault's audit list: the project's first file ("Created
project vault"), then each file stored, replaced or removed.

## In a run

A workstream lease carries its repository's files as ciphertext, only to a
computer that works in its own checkout (`git` transport) and holds the vault
key. A run whose repository has vault files waits, with the reason in its chat,
while no connected computer can open the vault. A worker that shares the
control plane's disk does not receive them.

After the worktree is prepared and before the agent starts, the worker
decrypts each file, checks its hash, and writes it at its path with its
recorded mode. It refuses a path that leaves the worktree. Where the repository
tracks a file at that path the tracked file wins, and the run says so. One
progress line names the files restored. A file removed from the vault is
deleted from the worktree on the next run.

Three things keep a restored file out of the repository:

1. each path is added to the repository's `info/exclude`;
2. the platform's commit unstages the vault paths after staging, so a file
   forced into the index is not committed by it;
3. before every push the worker walks the commits about to be pushed and fails
   the run, pushing nothing, if one adds a vault path or a file with the same
   contents under another name.

Values from the files (each environment value of eight characters or more, and
the whole text of a small file) are redacted from what the run reports: events,
logs and its summary.

**Edits are not saved back.** A change an agent makes to a restored file stays
in that worktree and is overwritten by the vault's copy on the next run. To
change a file, edit it in your checkout and use "Replace from this computer".

## Rotation

Rotating the vault key (Settings → Security) re-encrypts every vault file with
the credentials, in the same write: the rotation read lists them, the app
re-encrypts each under its own project, repository and path, and the control
plane refuses a rotation that does not cover every stored file. Ciphertext made
with the old key no longer opens.

## Not here yet

Per-project keys, loading values into a run's environment instead of files, and
moving the plaintext project configuration values into the vault.
