# Can Codex and Grok run on centrally refreshed subscription tokens?

Status: research note for `ptask_6ce5123195`. Checked **2026-11-14**. This is a
spike: it decides whether a credential broker is worth building. No broker,
proxy, schema, migration, dependency or product code was built.

**Update (path forward).** Further verification reported by the user points to
one design: a persistent broker service, co-located with the API on an
always-on instance, that owns the only refresh lineage, with workers anywhere
acting as short-lived-token clients. This note now records that deployment
shape and the constraints it must satisfy. It does not turn the remaining
vendor-policy checks into passes: live subscription billing and the vendor's
reuse/revocation behaviour are still gates. The `codex exec` findings below are
unchanged; the Codex path uses the **app-server**, not `codex exec`.

The question is narrow. A single central refresher plus a wait-for-the-new-token
lock only works if each harness can run on a short-lived access token **without
a usable refresh token**. If the harness insists on refreshing itself, the
broker has a second writer and the premise fails for that harness. The three
gates are:

1. **Self-refresh** — can the harness run on an injected token without doing
   its own OAuth refresh?
2. **Provider terms** — do the consumer subscription terms allow one login to
   drive several concurrent automated machines?
3. **Crash between vendor rotation and persist** — if the vendor rotates the
   refresh token, what happens to the old one, and can a durable in-flight
   record plus a reconnect path make the failure safe?

## Verdict

| Harness | Q1 self-refresh | Q2 consumer terms | Q3 rotation/crash | Recommendation |
| --- | --- | --- | --- | --- |
| **Codex CLI 0.167.0** | **Conditional pass via the app-server.** `codex exec` refreshes ChatGPT auth itself and is **not** usable with the broker. The app-server's documented-but-experimental `chatgptAuthTokens` mode accepts a host-supplied token and delegates refresh to the host. `codex login --with-access-token` is still an enterprise/Agent Identity path, not a Plus/Pro token. | **No affirmative right.** The terms prohibit sharing credentials or making the account available to anyone else, and prohibit circumventing rate limits. OpenAI's sharing policy tolerates one person on multiple devices; a broker serving several people, or one that multiplies a single allowance, is not covered. | **Fail for a multi-writer broker; mitigable only by a singleton broker.** ChatGPT refresh tokens are single-use in practice. Reuse produces `refresh_token_reused`, which Codex maps to a terminal "log out and sign in again"; an issue report describes the grant being revoked for **every** client sharing `~/.codex`. Codex serializes the `auth.json` write but not the network refresh, and its in-flight record is in memory. One always-on broker with a durable in-flight record can make this a controlled reconnect instead of a fleet-wide logout, but only a live crash test proves the vendor behaviour. | **Build the singleton broker with app-server `chatgptAuthTokens`; keep API credits as the fallback** until the live billing and rotation gates pass. |
| **Grok Build 1.0.70** | **Pass.** The documented `auth_provider_command` / `GROK_AUTH_PROVIDER_COMMAND` runs a token-producing command and re-runs it on expiry or `401` with `GROK_AUTH_EXPIRED=1`. The provider JSON's `refresh_token` is optional and is not used for an OAuth refresh grant. | **Conditional / no affirmative right.** The consumer terms prohibit sharing credentials or making the account available to anyone else, and the AUP prohibits unauthorized automated access and rate-limit circumvention. One person's own machines are not clearly prohibited; a team or shared-account broker is. | **Unverified.** The client has a cross-process `auth.json.lock`, sibling-token adoption and explicit reuse-avoidance, plus a client-side grace use while the access token is still valid. xAI's server-side rotation, grace and family-revocation policy is not public. The singleton broker must own the lineage and pass a live crash/reuse test. | **Build the singleton broker with `auth_provider_command`;** same live gates, otherwise API credits. |

**Path forward in one line:** one always-on broker, co-located with the API,
owns the only refresh lineage; workers anywhere are short-lived-token clients.
Codex uses app-server `chatgptAuthTokens`; Grok uses `auth_provider_command`.

**Which gate still matters:**

- **Codex:** Q1 fails for `codex exec`; the app-server path fixes the harness
  writer, but Q3 only becomes manageable with a singleton broker and a live
  crash test. Q2 is still a terms decision for shared/team use.
- **Grok:** Q1 passes. Q3 is the open technical gate. Q2 is the same
  single-user-versus-team terms decision.

## What was actually installed and tested

| Item | Version / path | How it was used |
| --- | --- | --- |
| Codex CLI | `codex-cli 0.167.0`, Homebrew cask at `/opt/homebrew/bin/codex` | Primary Codex experiments. The npm wrapper at `~/.n/lib/node_modules/@openai/codex` is `0.116.0` but its vendored Darwin binary is missing, so `codex --version` through the npm shim fails with `ENOENT`. |
| Grok Build | `grok 1.0.70 (f50904eaee6c) [stable]`, `/Users/sjaakiejj/.grok/bin/grok` → `~/.grok/downloads/grok-1.0.70-macos-aarch64` | Primary Grok experiments. |
| Claude Code | `2.1.325` | Present, not the subject. Used only as the known headless-token benchmark. |
| OpenCode | `/opt/homebrew/bin/opencode` | Present, not the subject. |

I ran a real local experiment for both harnesses. Each used a throwaway
`CODEX_HOME` / `GROK_HOME` under the worktree, a fake access token, and a local
Node stub on `127.0.0.1`. I did not sign in to any provider, did not read a real
`auth.json`, and did not use a real credential. The fake tokens are deliberately
redacted from this note.

## Q1 — self-refresh

### Codex 0.167.0

**What is documented.** Codex's official auth guide says:

> For sign in with ChatGPT sessions, Codex refreshes tokens automatically during
> use before they expire, so active sessions usually continue without requiring
> another browser login.
>
> — [Authentication](https://learn.chatgpt.com/docs/auth), checked 2026-11-14

The official CI/CD guide is even more explicit:

> Codex already knows how to refresh a ChatGPT-managed session. […] if a request
> gets a `401`, Codex also has a built-in refresh-and-retry path. That means the
> supported CI/CD strategy is not "call the refresh API yourself." It is "run
> Codex and persist the updated `auth.json`." […] API keys are still the
> recommended default for automation.
>
> — [Maintain Codex account auth in CI/CD (advanced)](https://learn.chatgpt.com/docs/auth/ci-cd-auth), checked 2026-11-14

That is the opposite of the broker premise: the vendor documents the harness as
the refresher and the `auth.json` file as the persistence point.

The documented token-only login is **not** a consumer subscription token path.
`codex login --with-access-token` is documented under "Use Codex access tokens
for enterprise automation":

> In ChatGPT Enterprise workspaces, admins can grant the access token permission
> so permitted members can create Codex access tokens for trusted, non-interactive
> Codex local workflows.
>
> — [Authentication](https://learn.chatgpt.com/docs/auth)

The access-token guide adds that Codex access tokens are "currently supported for
ChatGPT Business and Enterprise workspaces" and are "ChatGPT workspace
credentials scoped to Codex permissions"
([Access tokens](https://learn.chatgpt.com/docs/enterprise/access-tokens),
checked 2026-11-14).

In the 0.167.0 source, `classify_codex_access_token` routes an `at-` string to
`PersonalAccessToken` and every other JWT to `AgentIdentityJwt`
([`codex-rs/login/src/auth/access_token.rs`](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/login/src/auth/access_token.rs)).
A normal ChatGPT OAuth access token is not either of those. My local test
confirmed the consequence: piping a ChatGPT-shaped JWT to
`codex login --with-access-token` failed with:

```
Error logging in with access token: failed to decode agent identity JWT: invalid credential JSON
```

`CODEX_ACCESS_TOKEN` is the same path: it is read by
`read_codex_access_token_from_env` and classified by the same function
([`manager.rs`](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/login/src/auth/manager.rs)).
With a ChatGPT-shaped JWT in `CODEX_ACCESS_TOKEN`, Codex went to
`api.openai.com/v1/responses` as an API/identity credential, not to the ChatGPT
subscription backend.

**What exists but is not a documented CLI mode.** Codex has an in-memory
`AuthMode::ChatgptAuthTokens` for "ChatGPT auth tokens supplied by an external
host application"
([`protocol/src/auth.rs`](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/protocol/src/auth.rs)).
In that mode `refresh_token` is an empty string, and
`refresh_token_from_authority_impl` deliberately does nothing for
`ChatgptAuthTokens` — it returns `Ok(())` instead of calling the token endpoint
([`manager.rs`](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/login/src/auth/manager.rs)).
The host is asked to supply a new token through the app-server request
`account/chatgptAuthTokens/refresh`
([`app-server/src/external_auth.rs`](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/app-server/src/external_auth.rs),
[`app-server-protocol/src/protocol/v2/account.rs`](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/app-server-protocol/src/protocol/v2/account.rs)).

That is a real host-supplied-token mode, and it does not self-refresh. The
app-server documentation now describes it as experimental and "intended for host
apps that already own the user's ChatGPT auth lifecycle. The host application
supplies an `accessToken`, `chatgptAccountId`, and optional `chatgptPlanType`
directly, and must refresh the token when asked"
([Codex App Server § Authentication modes](https://learn.chatgpt.com/docs/app-server),
checked 2026-11-14). The protocol still marks the login variant:

> [UNSTABLE] FOR OPENAI INTERNAL USE ONLY - DO NOT USE.
> The access token must contain the same scopes that Codex-managed ChatGPT auth
> tokens have.
>
> — `account/login/start.chatgptAuthTokens`, `app-server-protocol/src/protocol/v2/account.rs`

It is not exposed by `codex exec`. Using it would mean replacing the adapter's
`codex exec` invocation with an app-server client. That is a broker-adjacent
integration, not a supported CLI token-only mode.

I also tested a hand-written `auth.json` with `auth_mode: "chatgptAuthTokens"`,
an injected fake access token, and an empty refresh token. `codex exec` loaded it
and used the injected bearer, but on `401` it made **zero** token-endpoint calls
and failed the turn. That confirms the mode is token-only; it does not make the
mode supported or give it a retry path.

**Local results.**

| Experiment | Exact shape | Observed result |
| --- | --- | --- |
| Injected `chatgptAuthTokens`, empty refresh token | `codex exec --json --skip-git-repo-check -s read-only -c 'approval_policy="never"' "Reply with exactly: hello"` against a local `401` stub, `CODEX_REFRESH_TOKEN_URL_OVERRIDE` set | Exit 1. **0** `POST /oauth/token` requests. 62 requests reached the stub, all with the injected bearer. The turn failed with workspace-routing `401`. |
| Normal `chatgpt` auth, empty refresh token | Same command, `auth_mode: "chatgpt"`, `refresh_token: ""` | Exit 1. **16** `POST /oauth/token` requests, body `{"grant_type":"refresh_token","refresh_reason":"unauthorized_recovery","refresh_token":""}`. Codex kept retrying its own refresh path. |
| Normal `chatgpt` auth, vendor says `refresh_token_reused` | Same command, stub token endpoint returned HTTP 400 `{"code":"refresh_token_reused"}` | Exit 1 after **one** token call. The turn failed with "Your access token could not be refreshed because your refresh token was already used. Please log out and sign in again." `auth.json` was unchanged. |
| Normal `chatgpt` auth, successful rotation | Stub token endpoint returned a new access token, refresh token and valid fake `id_token` | `auth.json` was rewritten with the new access token and new refresh token. The run itself timed out because the stub kept returning `401` on the model request, which produced a refresh loop; the persistence observation is the relevant part. |

**Finding (observation).** In the documented consumer ChatGPT path, `codex exec`
refreshes itself before expiry and on `401`. `--with-access-token` and
`CODEX_ACCESS_TOKEN` are enterprise access-token / agent-identity paths, not a
ChatGPT subscription token. The only host-supplied ChatGPT token path is the
experimental app-server protocol (or an unsupported `auth.json` mode).

**Inference.** A broker cannot simply hand `codex exec` a short-lived access
token with no refresh token. It would need either (a) an app-server client that
answers `account/chatgptAuthTokens/refresh`, or (b) a local proxy that answers
Codex's OAuth token endpoint. Both still leave the single-use refresh-token
problem in Q3, because the proxy/app-server would own the one refresh lineage
that every machine shares. **The path forward chooses (a)** and puts that one
lineage in the singleton broker described below.

### Grok 1.0.70

**What is documented.** Grok has a first-class external auth provider for exactly
this shape. The official enterprise guide lists it as a session authentication
method:

> | External auth provider | `auth_provider_command` in config | Refreshable: Yes | Corporate IdPs, custom token brokers |
>
> — [Enterprise Deployments § Authentication](https://docs.x.ai/build/enterprise), checked 2026-11-14

and describes the contract:

> Point Grok at an executable that produces a token on stdout:
>
> ```toml
> [auth]
> auth_provider_command = "/usr/local/bin/your-auth-provider"
> ```
>
> The command must print either a bare token string or JSON:
> `{"access_token": "...", "refresh_token": "...", "expires_in": 3600}`
> (`refresh_token` and `expires_in` are optional).
>
> Grok runs the command on two contracts and sets `GROK_AUTH_EXPIRED` to tell
> them apart. It is `1` on a background refresh over a credential Grok already
> holds: nobody is watching, and the command has a few seconds before Grok kills
> it — so mint silently or exit non-zero, never wait for input.

The shipped documentation embedded in the 1.0.70 binary also names the
environment variables `GROK_AUTH_PROVIDER_COMMAND`,
`GROK_AUTH_PROVIDER_LABEL`, `GROK_AUTH_TOKEN_TTL`, and
`GROK_AUTH_EARLY_INVALIDATION_SECS`. The binary's own strings say the same thing
in different words: `if auth_provider_command is set it handles all mid-session
refreshes; otherwise OIDC silent refresh is used`, and `Grok refreshes by
re-running your binary, not with an OAuth refresh grant` for the provider's
optional `refresh_token`.

**Local experiment.** I configured a scratch `GROK_HOME` with:

```toml
[auth]
auth_provider_command = "<worktree>/.spike-exp/grok-auth-provider.sh <worktree>/.spike-exp/grok-auth-invocations.log <worktree>/.spike-exp/grok-auth-count"
auth_provider_label = "Spike Stub"
auth_token_ttl = 60

[endpoints]
cli_chat_proxy_base_url = "http://127.0.0.1:18992/v1"
xai_api_base_url = "http://127.0.0.1:18992/v1"
```

The provider printed
`{"access_token":"stub-grok-token-N","expires_in":3600,"issuer":"https://stub.invalid"}`
— **no `refresh_token`**. The stub API returned `401` for every model request.
With a deliberately aged stored token, the debug log showed the exact recovery
path:

```
refresh_chain{token_type=ExternalBinary reason=ServerRejected}: auth: external binary refresh starting
refresh_chain{...}: auth: running external auth provider (headless) ... timeout_secs=7
refresh_chain{...}: auth: parsed external provider output as JSON has_refresh_token=false expires_in=Some(3600) issuer=Some("https://stub.invalid")
refresh_chain{...}: auth: external auth provider returned fresh token
refresh_chain{...}: auth.refresh.success
```

The provider log recorded `invocation=1 GROK_AUTH_EXPIRED=1`. The stub received
the new token; there was no HTTP request to an OAuth token endpoint — the only
"refresh" was re-running the command. The stored `auth.json` entry had
`"auth_mode": "external"`, and the local auth metadata reported
`subscription_tier: null` and `backend_billed: false` (local metadata, not proof
of server billing).

**Operational caveat observed.** With a freshly minted token, Grok's recovery
did **not** re-run the provider on the first `401`. It logged:

```
auth recovery: disk token is same as rejected, skipping
auth recovery: current token freshly minted, skipping refresh mint_age_seconds=21
```

It retried the same token, and only re-minted after the token was old enough
(the aged-token run). This is deliberate anti-hammer behaviour. It means a
broker that returns a token the server rejects for a non-expiry reason will burn
the retry budget rather than immediately asking for a different token.

**Finding (observation).** Grok 1.0.70 has a documented, non-interactive
external-auth-provider mode that runs a command, accepts a token with no usable
refresh token, and re-runs the command on `401`/expiry with
`GROK_AUTH_EXPIRED=1`. It does not need an HTTP proxy for the token endpoint.

**Inference.** This is the broker-friendly half of the spike. The broker would
supply a small local command (a "local helper") that returns the centrally
managed token; Grok treats it as the auth provider and never performs an OAuth
refresh grant itself. The helper must be fast and silent on
`GROK_AUTH_EXPIRED=1`, because Grok kills it after a few seconds.

## Q2 — provider terms

This section quotes the current consumer terms. The legal conclusion is
inference, not legal advice. The OpenAI quotes are from the **ROW Terms of Use**
(outside the EEA, Switzerland and UK); if the install is in those regions, check
the EU Terms variant. The xAI quotes are from the consumer Terms of Service and
Acceptable Use Policy.

### OpenAI / Codex with a ChatGPT plan

The Codex help article says the ChatGPT Terms of Use apply when you sign in to
Codex with an existing ChatGPT account
([Using Codex with your ChatGPT plan](https://help.openai.com/en/articles/11369540-using-codex-with-your-chatgpt-plan), checked 2026-11-14).

The ROW Terms of Use (Effective 2026-01-01) say:

> You may not share your account credentials or make your account available to
> anyone else and are responsible for all activities that occur under your
> account.
>
> — [OpenAI Terms of Use](https://openai.com/policies/row-terms-of-use/), checked 2026-11-14

and, under "What you cannot do":

> Interfere with or disrupt our Services, including circumvent any rate limits or
> restrictions or bypass any protective measures or safety mitigations we put on
> our Services.
>
> — same page

The OpenAI Account Sharing Policy adds the device nuance:

> Your OpenAI account is meant for you—the individual who created it. If someone
> else needs to use OpenAI's products, they should sign up for their own account.
>
> […]
>
> You are welcome to use your OpenAI account on multiple devices. However, please
> note that usage limits may apply depending on your account activity and
> subscription level.
>
> — [OpenAI Account Sharing Policy](https://help.openai.com/en/articles/10471989-openai-account-sharing-policy), checked 2026-11-14

**Finding.** The terms do not grant a right to fan one login across several
concurrent automated machines. They expressly prohibit sharing the account with
anyone else. OpenAI tolerates **one person** using multiple devices, subject to
usage limits, but a broker that serves several people, or that multiplies a
single person's allowance through concurrency, is outside that tolerance and
runs into the no-rate-limit-circumvention clause. A team deployment needs the
Business/Enterprise terms and access tokens, not a consumer subscription broker.

**Codex equivalent to `claude setup-token`?** No consumer-subscription equivalent
is documented. Codex has **Business/Enterprise access tokens** for `codex exec`
and app-server automation, but the docs scope them to ChatGPT Business and
Enterprise workspaces. The consumer path is still "sign in with ChatGPT and let
Codex refresh", or use an API key. The advanced CI/CD guide explicitly recommends
API keys as the automation default.

### xAI / Grok consumer subscription

The xAI consumer Terms of Service (Last Updated 2026-10-27) say:

> You may not share your account credentials or make your account available to
> anyone else, and are responsible for all activities that occur under your
> account.
>
> — [xAI Terms of Service — Consumer](https://x.ai/legal/terms-of-service), checked 2026-11-14

The Acceptable Use Policy (Effective 2026-08-14) prohibits, among other things:

> Accessing the Services through unauthorized automated or non-human means,
> whether through a bot, script, or otherwise

and

> circumventing any rate limits or restrictions or protective measures and safety
> mitigations

— [xAI Acceptable Use Policy](https://x.ai/legal/acceptable-use-policy), checked
2026-11-14.

**Finding.** The same non-sharing rule applies. xAI's AUP adds a direct
"unauthorized automated or non-human means" prohibition and a no-rate-limit-
circumvention rule. Grok's own headless mode and `auth_provider_command` are
documented, so automating through the official CLI is the authorized path; a
custom token broker is not automatically "unauthorized", but it must stay on the
documented surface and respect the single-account limits. One person's own
machines are not clearly prohibited; a broker serving several people is. The
"custom token brokers" wording in xAI's enterprise docs suggests the intended
audience is a corporate deployment, not a consumer subscription shared across
machines.

### Is this the Claude `setup-token` exception?

As the ticket notes, Claude Code's `claude setup-token` is the documented
headless exception: a long-lived token minted once for non-interactive use.
Neither Codex nor Grok has that exact consumer-subscription construct.

- **Codex:** no consumer equivalent. It has enterprise access tokens (Business/
  Enterprise only), and the app-server host-token protocol is explicitly
  experimental/internal.
- **Grok:** the closest equivalent is `auth_provider_command`, which is a command
  contract rather than a one-time token. It is documented, but under the
  enterprise authentication section and aimed at "Corporate IdPs, custom token
  brokers".

## Q3 — crash between vendor rotation and persist

### OpenAI / Codex

**What the code does.** A ChatGPT refresh response may contain a new
`access_token`, `id_token` and `refresh_token`; `persist_tokens` writes them back
to `auth.json` only after the network response is received
([`manager.rs`](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/login/src/auth/manager.rs)).
The refresh endpoint is
`https://auth.openai.com/oauth/token` by default, overridable with
`CODEX_REFRESH_TOKEN_URL_OVERRIDE`.

The client distinguishes three terminal reuse/rotation failures:

| Provider error code | Codex reason | User-facing message |
| --- | --- | --- |
| `refresh_token_expired` | `Expired` | "Your access token could not be refreshed because your refresh token has expired. Please log out and sign in again." |
| `refresh_token_reused` | `Exhausted` | "Your access token could not be refreshed because your refresh token was already used. Please log out and sign in again." |
| `refresh_token_invalidated` | `Revoked` | "Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again." |

— `classify_refresh_token_failure` and the `REFRESH_TOKEN_*_MESSAGE`
constants in
[`manager.rs`](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/login/src/auth/manager.rs)

There is a guarded reload before refresh: if a newer compatible token is already
on disk, Codex adopts it instead of spending the cached refresh token
(`reload_if_account_id_matches`, same file). That helps a **same-store** race
where another local process already wrote the new token. It does not help a
crash between the vendor response and the write, because the new token never
reaches disk.

Codex does serialize the **storage commit** with an `auth.lock` file lock next to
`auth.json`, but that lock is taken inside `persist_tokens` **after** the network
refresh. The `refresh_lock` that guards the refresh path is an in-process
semaphore. Two processes can read the same old refresh token, both send it to
the vendor, and only the write is serialized; the loser's compare-and-save then
fails. The in-flight record is `unsettled_chatgpt_refresh`, which is in memory,
so a process crash loses it. The Codex PR that added the stale-auth reload
explicitly lists "cross-process locking, app-hosted `chatgptAuthTokens`, and
cross-device auth divergence" as unchanged
([PR #15127](https://github.com/openai/codex/pull/15127), checked 2026-11-14).

**Observed local behaviour.** With a stub token endpoint returning HTTP 400
`refresh_token_reused`, Codex made exactly one refresh call and failed the turn
with the "already used" message; `auth.json` was left unchanged. That is a clear
terminal error, not a silent loop, in 0.167.0.

**Field evidence.** A 2026-09 issue against the Codex plugin describes the
multi-writer failure precisely:

> Codex refresh tokens are single-use, so when the access token expires, the
> first app-server to refresh rotates the token and every other live app-server
> is left holding a used one. Their refresh attempts then fail with
> `refresh_token_reused`, and in our case the grant was revoked for **every**
> client of that `~/.codex`, including plain `codex exec`, until a manual
> re-login.
>
> — [openai/codex-plugin-cc issue #789](https://github.com/openai/codex-plugin-cc/issues/789), checked 2026-11-14

An earlier IDE-extension issue reports the same error and an infinite spinner
with no re-auth prompt in Codex 0.125.0
([openai/codex issue #19803](https://github.com/openai/codex/issues/19803)).
That UI symptom is version-specific; the terminal error is still the same
failure class.

**Finding.** On the evidence available, OpenAI's refresh tokens are single-use
and rotating in practice: the client has a dedicated `refresh_token_reused`
failure, and the field report above says the old token is spent. A crash between
rotation and persist leaves the old token on disk, and the next refresh is a
reuse. The client treats that as terminal re-login. Field evidence says the
grant can be revoked for every client sharing the same `~/.codex`. There is no
documented grace window, and no cross-process lock around the network refresh to
prevent two processes from spending the same lineage.

**Inference.** A durable in-flight record plus a clear reconnect path is
**necessary but not sufficient**. It can make the failure visible and prompt a
re-login, but it cannot avoid the re-login, and it does not stop a second live
Codex process or machine from spending the same refresh token. For a
**multi-writer** broker, that failure mode is not acceptable: one crash can log
out every machine. A **singleton** broker with a durable attempt record can turn
it into a controlled `needs_reconnect`, but it still cannot recover a token the
vendor never re-issued. That is why the Codex path is app-server + singleton
broker, not `codex exec` + a shared `auth.json`, and why a live crash test is
still a gate rather than a proven pass.

### xAI / Grok

**What the code does.** Grok's OAuth path is visibly aware of rotation races. The
1.0.70 binary contains these code paths and log strings:

- `auth.json.lock` — a cross-process lock file next to `auth.json`.
- `auth: refresh adopted sibling token pre-lock`,
  `auth: adopted sibling token after lock timeout`,
  `auth: adopted sibling token after lock-loss revalidation`.
- `auth: returning transient to avoid refresh token reuse` — when the lock
  holder cannot be reached within the timeout, Grok returns a transient error
  rather than sending a possibly-stale refresh token.
- `auth: sibling-rotation detected; demoting to transient`.
- `auth: refresh failed but token still valid (grace), using cached`.
- `auth: the refused refresh token stayed in auth.json`;
  `auth: the stored login needs a new sign-in`.

These strings are embedded in the 1.0.70 macOS binary and were extracted with
`strings`; they are observations of shipped code, not a public specification.
The client clearly tries to avoid a second writer and to adopt a sibling's newer
token rather than replay an old refresh token.

**What is not public.** I found no xAI statement of whether the server rotates
the refresh token on every refresh, whether it gives the old token a grace
window, whether it detects reuse, or whether it revokes the whole session/family.
The client's "grace" log line is a client-side use of a still-valid access token,
not a vendor grace window. The public enterprise docs only say OIDC "supports
`refresh_token` grants for automatic renewal"
([Enterprise Deployments](https://docs.x.ai/build/enterprise), checked
2026-11-14).

**Interaction with the broker.** If the broker uses
`auth_provider_command`, Grok itself never holds or spends the refresh token; the
broker's helper owns it. Grok's cross-process lock therefore protects only
Grok-to-Grok refreshes, not the broker's store. The crash window is the broker's:
vendor returns new refresh token, broker crashes before writing it, next run
presents the old one. Whether that is a recoverable "sign in again" or a
whole-family revocation is exactly what is not public.

**Finding (observation).** Grok's client is better prepared for rotation races
than Codex's: it has a cross-process lock, sibling adoption, and reuse-avoidance.
**Inference.** If xAI responds to reuse with a clear terminal error and does not
revoke the whole family, a durable in-flight record plus a reconnect path is
enough to make the broker failure acceptable. If xAI family-revokes like the
OpenAI report, it is not. This needs a live-account crash test.

### Crash-recovery summary

| Harness | Old refresh token after a lost persist | Recoverable without re-login? | Safe for a central broker? |
| --- | --- | --- | --- |
| Codex / OpenAI | Reuse is terminal (`refresh_token_reused`); field report says the grant can be revoked for every client | No. Re-login is the documented recovery. Same-store reload only helps if the new token already reached disk. | **No for a multi-writer broker.** A singleton broker with a durable attempt record can turn it into a controlled `needs_reconnect`, but it cannot avoid the re-login. |
| Grok / xAI | Client avoids replay with `auth.json.lock` and sibling adoption; a permanently refused refresh leaves the old token in `auth.json` and asks for a sign-in | Likely, with a clear `grok login` reconnect path, if the server returns a terminal error rather than a family revocation | **Unverified.** The client mitigations are good, but the broker bypasses them and xAI's server policy is unknown. |

## Deployment shape: one broker, many workers

The broker is a **control-plane singleton**, not a worker. Workers are execution
clients. The API is already the always-on control plane and already owns
Postgres, so the default is to run the broker **inside the API process** (or as
a sibling service on the same always-on instance) and let workers reach it over
the existing authenticated API.

```
workers anywhere ── authenticated HTTPS/WS ──► API + broker (one process/instance)
                                                   │
                                                   ├─ Postgres: lineage, leases, in-flight record, audit
                                                   └─ vendor token endpoint
```

This is a **token authority, not an inference proxy**. Workers still call the
vendor directly with the short-lived access token; the broker only mints it,
refreshes it, and owns the refresh lineage.

### Why it must be a singleton

The refresh token is single-use. Two brokers (or one broker plus one harness)
refreshing the same account recreates the exact Codex failure in Q3: one process
rotates the token, the other spends the old one, and the vendor reports
`refresh_token_reused`. The broker therefore needs **one active refresher per
subscription/account**:

- a Postgres advisory lock, or a `SELECT ... FOR UPDATE SKIP LOCKED` lease row,
  names the one process allowed to refresh;
- waiters park on the broker, not on the vendor, and receive the same new access
  token when the refresh completes;
- if the lock is lost or the lease expires, the broker stops refreshing rather
  than racing;
- the current API is already **one replica** with `update_config.order:
  stop-first` because run leases and the worker hub are in memory. Putting the
  broker in that process adds no new scaling constraint. If the API ever scales
  horizontally, the broker needs leader election or its own singleton
  deployment before the second replica starts.

### What the broker owns

- The encrypted refresh token, and the only code path allowed to exchange it.
- A durable refresh-attempt record: old token generation, new token generation,
  start/commit time, outcome, and whether a retry is safe. This must survive a
  process crash; the Codex `unsettled_chatgpt_refresh` is in memory and is not
  enough.
- A short-lived access-token mint endpoint for workers. The response contains
  `accessToken`, `expiresAt`, `accountId`, and `planType`; it never contains the
  refresh token.
- Audit: which run/worker asked for which account token, when, and the outcome.
  Never log the token itself.

Workers are stateless in the credential flow: no refresh token on worker disk,
no `auth.json` copied from machine to machine, no token in the lease or event
log. Encrypt the refresh token at rest with a key held outside the database
(environment secret or KMS), not with the API token.

### Worker contract

- **Grok:** the worker's `auth_provider_command` helper calls the broker's mint
  endpoint and prints the token JSON to stdout. On `GROK_AUTH_EXPIRED=1` it must
  answer within the few-second headless budget. Grok never sees the refresh
  token.
- **Codex:** the worker runs `codex app-server`, injects the token via
  `account/login/start` `chatgptAuthTokens`, and answers
  `account/chatgptAuthTokens/refresh` by calling the broker. The app-server may
  ask immediately after login, so the worker's bridge must already be running.
  The budget is about 10 seconds.
- A run that cannot reach the broker should fail before it starts, or fail the
  turn on refresh; it must not fall back to a local refresh.

### Failure model

| Failure | Expected behaviour |
| --- | --- |
| Broker process dies after the vendor rotated the refresh token but before the broker committed it | The new token is lost. Mark the account `needs_reconnect`, stop retrying the old token, and prompt a clear re-login. The durable attempt record makes this a controlled stop, not a retry storm. This window is unavoidable unless the vendor offers idempotent refresh or a grace window. |
| Postgres unavailable | No new tokens can be minted. Runs with a still-valid short-lived token continue; new runs or refreshes fail with a clear broker-unavailable error. |
| Broker loses its lease/lock | Stop refreshing immediately. Do not send a possibly-stale refresh token. |
| Worker cannot reach the broker | Fail the run or the turn; never refresh locally. |
| Clock skew | Use the vendor `expires_in` with a safety margin; do not rely on local wall-clock alone. |

The first row is the important one: a durable record plus a reconnect path makes
the failure **visible and controlled**, but it does not magically recover a
rotated token the vendor never re-issued. That is why a live crash/reuse test is
still a gate.

### Three deployment cases

| Case | Where the API + broker run | Durable store | Workers | Status |
| --- | --- | --- | --- | --- |
| **1. Own setup** | One always-on Pi cluster instance (the existing `autopilot-api` deployment) | Postgres on the cluster | Anywhere; git mode when they cannot see the API's data directory | Design now; same shape as the current cluster deployment |
| **2. Self-host users** | The user's always-on box, Docker/Portainer or equivalent | Postgres, not PGlite, once more than one process can touch it | The user's machines; connect over HTTPS | Open; packaging and instructions are not designed yet |
| **3. GCP subscription** | Managed service with per-tenant isolation | Cloud SQL/Postgres plus KMS/Secret Manager | Customers' workers | **Deferred**; needs a separate product and legal decision |

#### 1. Own setup: Pi cluster and Postgres

The existing cluster guide already runs `autopilot-api` as one replica against
the shared Postgres, with workers on other machines in git mode
([deployment.md](deployment.md)). The broker fits the same shape:

- run it in the API process first; no second service, no new port, no new
  deployment unit;
- use `DATABASE_URL` Postgres, not PGlite; the deployment guide already rejects
  PGlite for the cluster because it is single-process and has no cross-process
  lock;
- keep the API at one replica, or add broker leader election before adding a
  second;
- expose the API over HTTPS (the existing Cloudflare tunnel) so remote workers
  and the Codex app-server bridge can reach the broker;
- back up Postgres and treat the broker's refresh lineage as part of the
  backup/restore story;
- monitor broker errors, refresh failures, and `needs_reconnect` accounts. If
  the Pi is down, existing short-lived tokens keep working until they expire;
  new runs cannot mint.

This is the path the user described: API and broker on the Pi, workers
elsewhere.

#### 2. Self-host users: what to learn from herdr

Herdr is a useful **shape** reference, not a solution. Its docs describe "a
background server plus one or more attached clients. The server owns panes and
process state. The client is the terminal UI attached to that server," with
detach/reattach and remote attach over SSH
([herdr concepts](https://herdr.dev/docs/concepts/),
[persistence and remote access](https://herdr.dev/docs/persistence-remote/),
checked 2026-11-14). That is the same broad split we need: one always-on server
owns durable state; thin clients attach from anywhere and reconnect.

Herdr does **not** solve credential brokering. It owns terminal processes, not
vendor refresh tokens; it has no per-account refresh lease, no token mint
endpoint, no multi-tenant isolation, and no vendor-terms story. Treat it as
inspiration for packaging, health, detach/reattach and remote-worker UX, not as
a dependency or a design we can copy wholesale.

The self-host deliverable still needs:

- a supported way to run API + broker + Postgres as one always-on stack;
- a first-run flow that connects the user's own subscription accounts without
  asking them to copy refresh tokens between machines;
- documentation for adding workers anywhere, with worker auth and HTTPS;
- upgrade/migration and backup/restore instructions;
- a clear "broker is down" and "reconnect this account" UX.

#### 3. GCP subscription model: deferred

This is explicitly deferred. It is not the same product as the single-tenant Pi
deployment:

- **Tenancy:** one broker per subscription/account is not enough; a managed
  offering needs per-tenant isolation of refresh lineages, workers and audit.
- **Runtime:** a stateless autoscaled service is the wrong shape for a
  singleton refresher. It needs a leader-elected singleton or a dedicated
  service with a Postgres lock, plus Cloud SQL/Postgres and KMS/Secret Manager.
- **Billing and limits:** subscription usage is metered per account; a resold or
  shared consumer plan is not a compliant multi-tenant model. This needs
  enterprise/API agreements before engineering.
- **Operations:** regional latency for the Codex 10-second callback and the Grok
  headless helper, data residency, key rotation, incident response and support.

Do not build the GCP variant as part of this spike. Record the constraints and
revisit after the single-tenant broker and the self-host story work.

## Explicit unknowns

These are the checks that only a live subscription account, or a vendor answer,
could settle. I did not sign in or buy an account.

1. **Codex app-server host tokens on a real consumer plan.** Does
   `account/login/start` with `chatgptAuthTokens` accept a real Plus/Pro access
   token, and does the backend bill it as subscription usage? The protocol is
   marked internal/experimental; I could not test a real token.
2. **OpenAI's current refresh-token policy.** The code and issue reports show
   single-use rotation and reuse detection; they do not establish whether OpenAI
   has a grace window, how long it is, or whether the family revocation in issue
   #789 is universal. A controlled two-process test on a disposable account would
   settle it.
3. **Codex consumer multi-machine tolerance.** OpenAI's sharing policy allows
   one person on multiple devices, but does not say how many concurrent
   automated runs are acceptable before it is treated as rate-limit
   circumvention. A live test with two or three concurrent `codex exec` runs
   would show the enforcement, not the legal answer.
4. **Grok external provider with a real consumer subscription token.** Does a
   grok.com subscription access token returned by `auth_provider_command` get
   accepted and billed as subscription usage, or does Grok treat external auth
   as BYO/enterprise and route it differently? My stub showed local metadata
   `auth_mode: External`, `subscription_tier: null`, `backend_billed: false`;
   that is not proof of server billing.
5. **xAI rotation/reuse/revocation policy.** Does xAI rotate on every refresh?
   Is there a grace window? Does reuse revoke the whole session or the whole
   family? Does `grok login` recover? Needs a live crash test.
6. **Terms enforcement for consumer multi-machine automation.** The terms are
   quoted above; whether a single user's several concurrent machines are
   "sharing" or "circumventing rate limits" is a legal/enforcement question, not
   something this spike can settle. The EU/UK/EEA OpenAI terms variant should be
   checked if that is the install region.
7. **Grok `auth_provider_command` stability.** The contract is documented in the
   1.0.70 docs and binary, but it is under "Enterprise Deployments" and could
   change. The broker would depend on it.
8. **Broker crash inside the rotation window.** Does the vendor's refresh
   endpoint support idempotency, a grace window, or a retry-safe response after
   the old token was spent? If not, no durable record can recover the new token;
   the broker can only mark the account `needs_reconnect` and require a
   re-login. This is the difference between "controlled reconnect" and
   "fleet-wide logout".
9. **Remote callback latency.** The Codex app-server bridge has about 10 seconds
   and Grok's `GROK_AUTH_EXPIRED=1` helper has a few seconds. A worker in
   another network/region calling the broker adds latency; measure both paths
   before promising "workers anywhere".
10. **Self-host packaging.** Herdr is a shape reference, not an evaluated
    dependency. A separate design pass is needed for installation, upgrades,
    backups, worker auth, and the first-run account connection.
11. **GCP multi-tenant model.** Deferred. It needs per-tenant isolation, a
    singleton/leader-elected refresher, billing/quota, data residency and
    enterprise/API agreements. Do not infer the consumer terms permit resale or
    shared accounts.

## Recommendation

The path forward is **one broker service, two harness adapters, workers as
clients**. Build the broker as a module of the API first, backed by Postgres,
with a single active refresher per account. Do not build a per-worker broker or
a per-machine refresher; that recreates the multi-writer failure.

### Codex — build the app-server path, not `codex exec`

The technical path is real, but it is not the current adapter:

- switch the Codex worker adapter from `codex exec` to a small
  `codex app-server` client;
- inject the broker's short-lived token with `chatgptAuthTokens`;
- bridge `account/chatgptAuthTokens/refresh` to the broker's mint endpoint and
  answer within about 10 seconds;
- never run `codex exec` against the broker: it self-refreshes and will spend
  the refresh lineage behind the broker's back.

Keep **API credits as the fallback** until these gates pass:

1. a live Plus/Pro token is accepted through the app-server path and billed as
   subscription usage;
2. a deliberate broker crash between vendor rotation and persist produces a
   controlled `needs_reconnect`, not a family revocation;
3. the terms decision covers the intended machines and users.

For a **ChatGPT Business/Enterprise** workspace, the documented Codex access
token (`codex login --with-access-token` with an `at-` token) remains a simpler
compliant alternative to a broker.

### Grok — build the `auth_provider_command` path

Grok is the cleaner adapter. The worker's helper calls the broker's mint
endpoint and prints the token JSON; Grok re-runs that helper on expiry/`401` with
`GROK_AUTH_EXPIRED=1`. The refresh token stays on the broker, never on the
worker.

Keep the same gates:

1. **Live billing check.** A real grok.com consumer subscription token returned
   by the helper must be accepted and billed as subscription usage, not API or
   enterprise.
2. **Live crash/reuse check.** Crash the broker between vendor rotation and
   persist, then confirm `grok` fails with a clear terminal error and
   `grok login` recovers without a family revocation.
3. **Terms scope.** Keep the broker to one person's own machines and within the
   plan's usage limits; do not share the account across people. Treat a team
   deployment as an Enterprise/Business question.

If those cannot be tested or approved, keep Grok on API credits too. The terms
risk applies to both harnesses; the architecture does not remove it.

### Build order

1. **Broker in the API process**, Postgres-backed: account rows, encrypted
   refresh token, one active refresh lease, durable attempt record, mint
   endpoint, audit. No new deployment unit.
2. **Grok helper** on the worker: calls the mint endpoint, prints the token,
   handles `GROK_AUTH_EXPIRED=1` quickly. Run the live billing and crash tests.
3. **Codex app-server bridge** on the worker: login plus refresh callback to the
   broker. Run the live billing and crash tests.
4. **Self-host packaging** once the single-tenant Pi shape works: installation,
   upgrades, backups, worker auth, reconnect UX. Use herdr only as a shape
   reference.
5. **GCP subscription model** last, as a separate product/architecture and legal
   decision. Do not fold it into the first broker.

## If you still want to prototype `chatgptAuthTokens`

This is the only documented Codex path that accepts a host-supplied ChatGPT
access token and does not self-refresh. It is **experimental / internal**, not a
consumer production path, and it does **not** fix Q3: the host still owns the
single-use refresh lineage. Use it only for a disposable prototype.

### What you need

- A valid ChatGPT access-token JWT with the same scopes as a Codex-managed
  ChatGPT token, plus the `chatgptAccountId` it belongs to.
- An optional `chatgptPlanType` (`plus`, `pro`, `business`, etc.).
- A scratch `CODEX_HOME`. Do not paste a real token into chat, commit it, or
  write it into the worktree.

### Minimal sequence

1. Start the app server over stdio:

   ```bash
   CODEX_HOME=/tmp/codex-auth-proto codex app-server --listen stdio://
   ```

   The transport is newline-delimited JSON: one JSON-RPC object per line.

2. Initialize, opting into experimental APIs, then acknowledge:

   ```json
   {"method":"initialize","id":0,"params":{"clientInfo":{"name":"autopilot_broker_proto","title":"Autopilot Broker Prototype","version":"0.1.0"},"capabilities":{"experimentalApi":true}}}
   {"method":"initialized","params":{}}
   ```

3. Inject the token:

   ```json
   {"method":"account/login/start","id":1,"params":{"type":"chatgptAuthTokens","accessToken":"<jwt>","chatgptAccountId":"<account-id>","chatgptPlanType":"plus"}}
   ```

   Expected result and notifications:

   ```json
   {"id":1,"result":{"type":"chatgptAuthTokens"}}
   {"method":"account/login/completed","params":{"loginId":null,"success":true,"error":null}}
   {"method":"account/updated","params":{"authMode":"chatgptAuthTokens","planType":"plus"}}
   ```

4. Answer the refresh callback. When Codex gets a `401`, it sends a
   **server-initiated request** and waits about **10 seconds**:

   ```json
   {"method":"account/chatgptAuthTokens/refresh","id":8,"params":{"reason":"unauthorized","previousAccountId":"<account-id>"}}
   ```

   Reply with a fresh token:

   ```json
   {"id":8,"result":{"accessToken":"<new-jwt>","chatgptAccountId":"<account-id>","chatgptPlanType":"plus"}}
   ```

   Codex retries the original request after a successful refresh response.

5. Start a thread and turn as usual:

   ```json
   {"method":"thread/start","id":10,"params":{"model":"gpt-6.1-sol","cwd":"/path/to/worktree","approvalPolicy":"never","sandbox":"workspace-write"}}
   {"method":"turn/start","id":30,"params":{"threadId":"<thread-id>","input":[{"type":"text","text":"Reply with exactly: hello"}]}}
   ```

   Read notifications until `turn/completed`. The full app-server contract is at
   [Codex App Server](https://learn.chatgpt.com/docs/app-server).

### What I observed locally

With a scratch `CODEX_HOME` and a fake JWT, `codex app-server` accepted the
initialize handshake and returned:

```json
{"id":1,"result":{"type":"chatgptAuthTokens"}}
```

It then immediately sent a refresh request:

```json
{"method":"account/chatgptAuthTokens/refresh","id":0,"params":{"reason":"unauthorized","previousAccountId":"acct_spike"}}
```

My probe did not answer that request, so the login completed with
`success:false` and `"workspace routing discovery unauthorized (401)"`. The
lesson is operational: **the refresh callback is not optional and can arrive
immediately after login**, before any user turn. The app-server can ask for a
new token even when the token you just injected is fresh, because it also uses
the token for workspace routing and model-catalog requests.

### What the broker would still have to solve

The `chatgptAuthTokens` path removes Codex's self-refresh, but it does not remove
the Q3 problem. The host is now the single writer and must:

- keep one durable refresh-token lineage, with an in-flight record that survives
  a crash;
- persist a rotated refresh token before acknowledging the vendor response;
- answer `account/chatgptAuthTokens/refresh` within about 10 seconds;
- handle the case where the vendor says `refresh_token_reused` or
  `refresh_token_invalidated` by stopping retries and prompting a clear
  re-login;
- never let two app-servers or two machines each hold a refresh token; only the
  broker does.

If the host cannot do those things, `chatgptAuthTokens` only moves the failure
from Codex's process to the broker's process. That is why the recommendation
above is to build only the **singleton broker** and keep API credits as the
fallback until the live gates pass; this recipe is the Codex half of that
broker, or a disposable prototype.

## Appendix — exact commands and results

All commands ran on 2026-11-14 in the run worktree. `$PWD` is the worktree root.
The fake tokens are omitted; the scratch directories and stub servers are not
part of the deliverable and were removed before hand-off.

### Versions

```console
$ /opt/homebrew/bin/codex --version
codex-cli 0.167.0

$ grok --version
grok 1.0.70 (f50904eaee6c) [stable]

$ claude --version
2.1.325 (Claude Code)

$ command -v codex grok claude opencode
/Users/sjaakiejj/.n/bin/codex
/Users/sjaakiejj/.grok/bin/grok
/Users/sjaakiejj/.local/bin/claude
/opt/homebrew/bin/opencode
```

The npm `codex` shim is 0.116.0 and fails before `--version`:

```console
$ codex --version
Error: spawn /Users/sjaakiejj/.n/lib/node_modules/@openai/codex/node_modules/@openai/codex-darwin-arm64/vendor/aarch64-apple-darwin/codex/codex ENOENT
```

### Codex: documented token login rejects a ChatGPT-style JWT

```console
$ printf '%s' "$FAKE_CHATGPT_JWT" | env -u OPENAI_API_KEY -u CODEX_API_KEY \
    -u CODEX_ACCESS_TOKEN CODEX_HOME="$PWD/.spike-exp/codex-login-home" \
    /opt/homebrew/bin/codex login --with-access-token
Reading access token from stdin...
Error logging in with access token: failed to decode agent identity JWT: invalid credential JSON
# exit 1
```

### Codex: injected `chatgptAuthTokens` does not call the token endpoint

```console
$ env -u OPENAI_API_KEY -u CODEX_API_KEY -u CODEX_ACCESS_TOKEN \
    CODEX_HOME="$PWD/.spike-exp/codex-home" \
    NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost \
    CODEX_REFRESH_TOKEN_URL_OVERRIDE=http://127.0.0.1:18991/oauth/token \
    /opt/homebrew/bin/codex exec --json --skip-git-repo-check -s read-only \
    -c 'approval_policy="never"' 'Reply with exactly: hello' </dev/null
# exit 1
# token endpoint calls: 0
# stub requests: 62, all bearing the injected token
# final event: turn.failed (workspace routing discovery unauthorized 401)
```

The fake `auth.json` used `"auth_mode": "chatgptAuthTokens"`, a fake access
token, and `"refresh_token": ""`. This is an internal storage mode, not a
documented CLI mode.

### Codex: normal `chatgpt` auth with no refresh token self-refreshes

```console
$ env -u OPENAI_API_KEY -u CODEX_API_KEY -u CODEX_ACCESS_TOKEN \
    CODEX_HOME="$PWD/.spike-exp/codex-oauth-empty" \
    NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost \
    CODEX_REFRESH_TOKEN_URL_OVERRIDE=http://127.0.0.1:18991/oauth/token \
    /opt/homebrew/bin/codex exec --json --skip-git-repo-check -s read-only \
    -c 'approval_policy="never"' 'Reply with exactly: hello' </dev/null
# exit 1
# token endpoint calls: 16
# observed body: {"grant_type":"refresh_token","refresh_reason":"unauthorized_recovery","refresh_token":""}
```

### Codex: `refresh_token_reused` is terminal

```console
$ env -u OPENAI_API_KEY -u CODEX_API_KEY -u CODEX_ACCESS_TOKEN \
    CODEX_HOME="$PWD/.spike-exp/codex-reuse-home" \
    NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost \
    CODEX_REFRESH_TOKEN_URL_OVERRIDE=http://127.0.0.1:18993/oauth/token \
    /opt/homebrew/bin/codex exec --json --skip-git-repo-check -s read-only \
    -c 'approval_policy="never"' 'hi' </dev/null
# exit 1
# token endpoint calls: 1
# final event: "Your access token could not be refreshed because your refresh token was already used. Please log out and sign in again."
# auth.json: unchanged (cmp against the pre-run copy)
```

### Codex: successful rotation is written back to `auth.json`

```console
$ env -u OPENAI_API_KEY -u CODEX_API_KEY -u CODEX_ACCESS_TOKEN \
    CODEX_HOME="$PWD/.spike-exp/codex-rotate2-home" \
    NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost \
    CODEX_REFRESH_TOKEN_URL_OVERRIDE=http://127.0.0.1:18994/oauth/token \
    /opt/homebrew/bin/codex exec --json --skip-git-repo-check -s read-only \
    -c 'approval_policy="never"' 'hi' </dev/null
# exit 124 (timeout: the stub kept returning 401 on the model request, so the run looped)
# auth.json after: access_token=stub-new-access, refresh_token=stub-new-refresh, last_refresh updated
```

The timeout is an artifact of the stub always returning `401` on the model
request; the persistence observation is the relevant part.

### Grok: external auth provider re-mints on 401 with `GROK_AUTH_EXPIRED=1`

```console
$ env -u XAI_API_KEY -u GROK_CODE_XAI_API_KEY \
    GROK_HOME="$PWD/.spike-exp/grok-auth-home" NO_COLOR=1 \
    GROK_AUTH_PROVIDER_COMMAND="$PWD/.spike-exp/grok-auth-provider.sh $PWD/.spike-exp/grok-auth-invocations.log $PWD/.spike-exp/grok-auth-count" \
    GROK_AUTH_EARLY_INVALIDATION_SECS=0 \
    GROK_CLI_CHAT_PROXY_BASE_URL=http://127.0.0.1:18992/v1 \
    timeout 70 grok -p 'Reply with exactly: hello' --output-format json --cwd "$PWD" \
    --debug --debug-file "$PWD/.spike-exp/grok-debug2.log"
# exit 1 (the stub rejected every inference request with 401)
# provider log: invocation=1 GROK_AUTH_EXPIRED=1
# debug: auth: running external auth provider (headless)
# debug: auth: parsed external provider output as JSON has_refresh_token=false expires_in=Some(3600)
# debug: auth: external auth provider returned fresh token
# HTTP token endpoint calls: 0
```

The provider returned
`{"access_token":"stub-grok-token-N","expires_in":3600,"issuer":"https://stub.invalid"}`
with no refresh token. The stored `auth.json` entry had `"auth_mode": "external"`.
Grok's local auth metadata reported `subscription_tier: null` and
`backend_billed: false`; that is local state, not proof of server billing.

### Grok: fresh-token skip is deliberate

The same command with a freshly minted token produced no second provider
invocation and logged:

```
auth recovery: disk token is same as rejected, skipping
auth recovery: current token freshly minted, skipping refresh mint_age_seconds=21
```

Aged-token run (the previous command) did re-mint. This is the anti-hammer
behaviour described in Q1.

### App-server `chatgptAuthTokens` probe

A disposable Node client spawned `codex app-server` with a scratch
`CODEX_HOME=/tmp/codex-appserver-home`, sent `initialize` with
`capabilities.experimentalApi=true`, then sent `account/login/start` with a fake
ChatGPT-shaped JWT. The key output was:

```console
SERVER: {"id":0,"result":{"userAgent":"spike_probe/0.167.0 ...","codexHome":"/private/tmp/codex-appserver-home","platformFamily":"unix","platformOs":"macos"}}
SERVER: {"id":1,"result":{"type":"chatgptAuthTokens"}}
SERVER: {"method":"account/chatgptAuthTokens/refresh","id":0,"params":{"reason":"unauthorized","previousAccountId":"acct_spike"}}
SERVER: {"method":"account/login/completed","params":{"loginId":null,"success":false,"error":"workspace routing discovery unauthorized (401)",...}}
```

The fake token was accepted into external-token mode by `account/login/start`;
the immediate refresh request is the important part. The probe did not answer it,
so login completed with `success:false`. In a real host, that request must be
answered within about 10 seconds.

### Stub servers

The local stubs were Node HTTP servers on `127.0.0.1`:

- `stub-server.mjs` (ports 18991/18992): `401` for model/API paths; `200` with a
  rotated access/refresh token for `/oauth/token` and `/refresh`.
- `stub-reuse-server.mjs` (port 18993): `400` `refresh_token_reused` for
  `/oauth/token`; `401` otherwise.
- `stub-rotate-server.mjs` (port 18994): `200` with a valid fake `id_token`,
  new access token and new refresh token for `/oauth/token`; `401` otherwise.

They logged method, URL, selected headers and body length. No request left the
machine for the token endpoint. Codex's model-catalog request still went to
`chatgpt.com/backend-api/codex/models` rather than the configured
`chatgpt_base_url`; it carried only the fake token and was rejected. No real
credential was used.

### Safety

- No real `auth.json` was read or printed.
- No provider sign-in was performed.
- No subscription was purchased.
- Every token in the experiments was a fake string.
- The only files changed by this spike are this note; the scratch directories and
  background stub servers were removed before hand-off.
