# Environment access

An engineering run that needs something outside the repository (a cloud
project, a database, a third-party API) holds an *agent identity* for that
environment. The product names no provider: the agent discovers how the
environment's access is managed and proposes the setup as text.

Two approvals, never one (`apps/server/src/domain/access_grants.rs`):

| Approval | When | Retained |
| --- | --- | --- |
| `access_identity` | once per environment and identity | yes: read access is retained after setup |
| `access_write` | at the point of use, one write | never; single use |
| `access_followup` | a needs-you card with one action (verify setup, fresh review) | n/a |

- Every approval is a row in `approvals` and an `approval.requested` event, so
  the app shows it in the run's Activity like any approval. Its scope carries
  `approveLabel`, `declineLabel` and `alwaysAsk`; the chat approval widget
  reads them (`ChatWidgetData::approval_labels`).
- Tool auto-approve and "always allow" never decide these. The module does not
  read the project configuration, and `resolve_approval` refuses `remember` and
  `autoApprove` on any non-tool action.
- The credential is the native app's ciphertext under the install vault key
  (`access_grants.ciphertext`). It reaches a run only through
  `read_environment_access`, behind the same runtime gate as every vault entry
  (`runtime_vault_access`). It rotates with the vault (`accessGrants` in
  `harness.vault.rotate`) and is deleted on revoke. When no ready grant exists
  the run stops with the exact remaining step; the user's own login is never a
  fallback.
- The credential's own scope is the least-privilege control; nothing here
  narrows it.

Agent tools: `propose_environment_access`, `read_environment_access`,
`request_environment_write` (`/api/agent/tools/access/*`). App routes:
`/api/access-grants` (read, store credential, mark a manual step, revoke).

## A credential written into a file

A run that needs a named value from the project credential store as a file
(for example a token it must encrypt into a SOPS secrets file) asks for it
with `autopilot credential write --name <key> --path <file>`
(`apps/server/src/domain/credential_files.rs`). It follows the write
approval above:

| Approval | When | Retained |
| --- | --- | --- |
| `credential_file` | each transfer: one credential into one file for one run | never; single use |

- The approval names the credential, the destination file and the run with
  its computer (`credential_file_approval_detail` in
  `crates/contracts/src/credential_files.rs`). Declining, or not answering,
  writes nothing. It cannot be remembered or auto-approved.
- After approval the run calls `/api/agent/tools/credential-file/:id/write`
  once. The approval is spent first; the value (a project value, else the
  shared account value) is sealed to the run's computer and sent as
  `credential.file.write` only to a worker that advertised `credentialFiles`.
- The worker opens it in memory, adds it to the run's redactor, and writes it
  at the path inside the run's worktree with mode 0600, refusing a path that
  leaves the checkout and a file git tracks. The path joins the restored
  vault files' record (`apps/worker/src/project_files.rs`), so it is excluded,
  unstaged by the platform's staging, refused at push, and removed by the
  next run's restore.
- No tool answer, event, approval, log or audit entry carries the value. Each
  write, failed write and decline is in the settings audit
  (`credential.file.write`, `.fail`, `.decline`, subject `credential`), shown
  in Settings with the run that asked.
