# Environment access

An engineering run that needs something outside the repository (a cloud
project, a database, a third-party API) holds an *agent identity* for that
environment. The product names no provider: the agent discovers how the
environment's access is managed and proposes the setup as text.

Two approvals, never one (`apps/plugin-host/src/domain/access-grants.ts`):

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
  read the project configuration, and `resolveApproval` refuses `remember` and
  `autoApprove` on any non-tool action.
- The credential is the native app's ciphertext under the install vault key
  (`access_grants.ciphertext`). It reaches a run only through
  `read_environment_access`, behind the same runtime gate as every vault entry
  (`runtimeVaultAccess`). It rotates with the vault (`accessGrants` in
  `harness.vault.rotate`) and is deleted on revoke. When no ready grant exists
  the run stops with the exact remaining step; the user's own login is never a
  fallback.
- The credential's own scope is the least-privilege control; nothing here
  narrows it.

Agent tools: `propose_environment_access`, `read_environment_access`,
`request_environment_write` (`/api/agent/tools/access/*`). App routes:
`/api/access-grants` (read, store credential, mark a manual step, revoke).
