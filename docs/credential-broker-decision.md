# Credential broker: plan checkpoint and decision report

Status: implementation checkpoint for `ptask_91d52d2673` (subscription-backed
Codex and Grok from one central broker). Design basis:
[`credential-broker-spike.md`](credential-broker-spike.md), merged 2026-11-13.
This note records the two decisions the ticket reserved for the user, the
engineering decomposition, and exactly which claims are proven.

The run is unattended, so no user pick was available at the checkpoint. The
implementation therefore builds the plumbing for both options and chooses the
**labelled project setting** as the provisional interaction, because it is the
smaller surface and can be extended with a per-run confirmation without changing
the lease or run schema. This is an assumption, not a silent product decision.

## (a) Billing choice shape

The rule is fixed: every run states whether it draws on subscription usage or
API credits before it spends, and a failed subscription refresh never becomes a
credits run. The interaction was open. The two shapes and their tradeoffs:

| Shape | What the user sees | Strengths | Costs / risks |
| --- | --- | --- | --- |
| **Per-run confirmation** | A dialog or inline choice on the task before the run starts: Subscription or API credits, with the account and plan. | The most explicit; a subscription spend can never be inherited from an old project setting; easy to keep "credits" as the safe default. | Adds a stop to every run start (or every run whose project has no recent answer); needs a "remember for this project" escape hatch or it becomes click fatigue; the answer must be persisted on the run, not only in the client. |
| **Labelled project/profile setting** | A labelled `How runs pay` select in the project Harnesses tab (and the resolved label on every run, shown in the run inspector). | One decision covers a project; no interruption; the run still records the resolved mode before spending; a visible label makes it auditable. | A stale project setting can silently apply to a new task; changing it affects future runs only; the label must be prominent enough that it is not "silent". |

**Provisional implementation (this PR):** labelled project setting.

- `projects.configuration.billingMode` is `"subscription"` or `"credits"`; a
  profile's `settings.billingMode` wins over it when both are set.
- A missing setting resolves to **API credits**, never to subscription. On a
  harness the broker does not serve (Claude Code with its own or a vault
  sign-in, API-key harnesses) a missing setting keeps the stored mode `credits`
  but is labelled **Harness sign-in**: the run draws on whatever the harness
  signs in with, which may be the user's subscription. Such a run is labelled
  **API credits** only when the account holds an API key or a profile or
  project setting says credits.
- The resolved `{ mode, label, source }` is written to the `runs` row and the
  lease before the harness starts, and rendered as a chip in the workbench top
  bar and in settings.
- A subscription run with no healthy broker account fails before a lease with a
  reconnect instruction. It does not fall back.
- The run schema and the lease already carry the mode, so adding per-run
  confirmation later is a client/lease-start change, not a schema change.

**Usage-limit pauses.** A run that fails on a usage limit is paused instead of
failed. What it waits on decides what happens next, not the billing label:

- A window that resets by itself (the 5-hour or weekly limit named by the
  harness, or a window the account reports as exhausted) continues
  automatically one minute after the reset, or after 30 minutes when no reset
  time is known. This holds for a run labelled API credits too.
- It waits for a manual resume instead when the project switched automatic
  continue off, or after three automatic continues of the same run.
- An account that is out of credit (for example "credit balance is too low",
  `insufficient_quota`, a spending limit) does not reset by itself, so the run
  always waits for a manual resume.
- A refused credential is never a pause; the run fails with the reconnect
  state.

To switch to per-run confirmation, add the choice at task start and write the
same `billing_mode`/`billing_label`/`billing_source` fields; no broker change is
needed.

## (b) Live vendor evidence

There is no live subscription account in this worktree, and no credential was
requested or printed. The code and tests use fake tokens only.

### Proven locally (no live account)

- One Postgres-backed refresh lease per account; a loser waits for the winner's
  token and never sends the same refresh token. Covered by
  `apps/api/src/domain/credential-broker.test.ts` ("two waiters share one vendor
  refresh").
- The rotated refresh token is encrypted under the existing #262 vault key
  before the mint returns; the response contains only an access token. Covered
  by the same suite.
- A crash between vendor rotation and persist is represented by a durable
  `broker_refresh_attempts` row; the next mint marks `needs_reconnect` and does
  not replay the old token.
- A refused refresh marks the account `needs_reconnect` and is not retried.
- A revoked runtime cannot mint, a revoked account has no ciphertext, and a
  generation bump from a reconnect/rotation invalidates old lease capabilities.
- The Grok helper prints the broker token JSON within its headless budget and
  never prints the capability; tested against a local stub.
- The Codex app-server bridge injects a `chatgptAuthTokens` token and answers
  the immediate `account/chatgptAuthTokens/refresh` callback; tested against a
  fake app-server that forces the callback before the turn. The callback asks
  for a forced mint, because returning the cached token that was just rejected
  would retry the same failure; Grok's helper does the same when
  `GROK_AUTH_EXPIRED=1` is set.
- Codex subscription runs use the app-server path; `codex exec` remains the
  credits path and is not pointed at the broker.
- The native app includes a labelled project billing selector, the run's billing
  in the run inspector (Run tab, also before the run starts), a broker account panel, a visible `needs_reconnect` banner, a reconnect
  dialog, and a "Record live billing test" action.

### Still needs a live account (do not claim as proven)

1. **Recorded live billing test per harness.** A real Codex Plus/Pro token
   through the app-server and a real grok.com token through
   `auth_provider_command` must be accepted and billed as subscription usage.
   The native action "Record live billing test" exists for this; until it is
   used, the harness label stays `Subscription usage (unverified)` and the
   ticket's rule says it stays labelled credit-backed.
2. **Crash/reuse test.** Kill the API between the vendor's rotation and the
   commit, then confirm the vendor returns a terminal error, the account becomes
   `needs_reconnect`, and a fresh `grok login` / Codex sign-in recovers without a
   family revocation. The code makes the controlled stop; only the vendor can
   prove its revocation policy.
3. **Real remote latency.** The Codex callback budget (~10s) and the Grok
   helper budget (~4s) are bounded in code, but a real cross-region worker was
   not measured.

## Engineering decomposition (what this PR delivers)

1. **Broker core.** `apps/api/src/domain/credential-broker.ts` plus schema
   tables `broker_accounts`, `broker_refresh_leases`, `broker_refresh_attempts`
   and `broker_vault_keys`. The API process is the singleton refresher; the
   always-on deployment is already one replica. The mint endpoint is
   `POST /api/broker/mint`, authenticated by a lease-bound capability, not the
   operator session.
2. **Crypto.** The refresh token is stored as the existing #262
   XChaCha20-Poly1305 ciphertext under the **install vault key**. The broker
   obtains that key from an envelope sealed to an X25519 secret held outside
   Postgres (`AUTOPILOT_BROKER_SECRET_KEY`). No second algorithm or key format
   was introduced. Rotation re-encrypts broker ciphertexts in the same atomic
   vault rotation and re-seals the new key; revocation deletes the ciphertext.
   This is a genuine new pattern: the always-on control plane holds the vault
   key in memory while the broker is active. It is recorded here because it
   changes the #262 statement that the control plane never sees the key. A
   database export contains only the ciphertext and the sealed envelope; the
   plaintext refresh token and the key are not in any table, log, event or
   lease. The backup/restore story must keep `AUTOPILOT_BROKER_SECRET_KEY`
   separate from the database, or the exported broker rows cannot be opened.
3. **Grok adapter.** The worker writes no local login. Grok's
   `GROK_AUTH_PROVIDER_COMMAND` points at a bundled helper that calls the mint
   endpoint and prints the token JSON. Ambient `XAI_API_KEY` and a stale
   `auth.json` are removed for a subscription run.
4. **Codex adapter.** The worker runs `codex app-server`, logs in with
   `chatgptAuthTokens`, and answers `account/chatgptAuthTokens/refresh` through
   the broker. The bridge is installed before login because the callback can
   arrive immediately.
5. **Explicit billing.** Project selector + run/lease label + `needs_reconnect`
   state + no fallback. A broker outage returns a clear `503`; in-flight runs
   with a valid access token are unaffected because the token is already in the
   worker process.
6. **Lifecycle.** Reconnect/revoke/rotation bump the account generation; old
   lease capabilities fail. Revoking a runtime fails mint before any vendor
   call.

## Design language

No new visual pattern was introduced: the broker lives in the existing Settings
panel, tag, banner and dialog patterns, and the billing label is an existing
fact row in the run inspector (it was a top-bar tag until the header cleanup). `DESIGN.md` is therefore unchanged. The new *security* pattern
(the control plane holding the sealed-to-it vault key while minting) is recorded
above, not in the visual design guide.

## Follow-ups (not in this PR)

- Per-run confirmation if the user prefers it (see (a)); the schema already
  supports it.
- Record the live billing and crash/reuse evidence, then flip the harness label
  through the existing action.
- Self-host packaging and the GCP multi-tenant variant remain out of scope per
  the ticket. Do not build them here.
