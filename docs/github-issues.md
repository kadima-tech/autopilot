# GitHub Issues integration

Each project can have its own **GitHub Issues** connection. Open a project's
*Integrations* tab and click **Connect with GitHub** to authorize Autopilot
through GitHub's OAuth device flow. Once approved, the panel lists the
repositories the connected account can access; search for the one this project
should own and select it. No personal access token or `owner/name` string is
copied into the browser. The repository and sync settings are project-scoped, so
two projects can point at different repositories and disabling one does not
affect the other.

The GitHub **account** is not project-scoped: authorizing identifies a person,
so the OAuth credential is stored once per GitHub host for the whole install
(`app_settings` key `integration:github:account:<apiBaseUrl>`). Any other
project opens its GitHub panel straight to the repository picker without a new
device-flow code. Keeping a single copy also matters for expiring GitHub App
tokens, whose refresh tokens rotate on use.

The implementation is the same provider-neutral pipeline as Linear:

The plugin is native in the server (`apps/server/src/plugins/github.rs`):

- `github/tracker.rs` owns the tracker: the public view and auth, the
  issue a card carries, its branch and change-request ticket, and its images;
  `github/sync.rs` owns the REST client for issues, the sync and the claim,
  on the rules every tracker shares in `domain/tracker_sync.rs`.
- `github/oauth.rs` owns the device-flow handshake and stores the resulting
  access token as the install's GitHub account.
- `github/account.rs` owns that shared account: loading, saving and
  renewing it, and the precedence rules below.
- `GitHubPlugin` registers `github` as a tracker alongside `linear`; save,
  read and sync paths dispatch through the tracker registry, and its routes
  are `src/routes/github.rs`.
- `apps/server/src/domain/integration_sync.rs` runs a project's connections for
  **Sync now** and for the background poll.

## Connecting with GitHub OAuth

Autopilot uses the OAuth **device authorization grant**, which is designed for
apps that run on the user's machine: only a public client id is required, no
client secret is stored, and there is no callback URL to register.

1. In GitHub, open **Settings → Developer settings → OAuth Apps → New OAuth
   App**. The homepage and callback URLs are not used by the device flow; set
   them to the Autopilot URL you use (for example `http://127.0.0.1:3001`).
2. Open the new app and enable **Device Flow**.
3. Put the app's client id in the checkout's `.env` (or export it):

   ```bash
   GITHUB_OAUTH_CLIENT_ID=Iv1.example
   GITHUB_OAUTH_SCOPE="repo workflow read:packages"
   ```

   The API loads `.env` itself, so this works with `pnpm dev`, `pnpm dev:api`
   and the desktop app. Restart the API after changing the file; an already
   exported variable takes precedence over `.env`.

4. In the project's *Integrations* tab, click **Connect with GitHub**. Enter the
   short code shown in Autopilot at the GitHub verification URL. The panel polls
   the server while it waits; once approved, the token is stored as the install's
   GitHub account, the connected account is shown, and the repository picker
   opens. `GET /api/integrations/github/oauth/status` reports that account
   (login and scopes, never the token), so projects without a connection reuse it.
   Search for the repository and select it to link the connection.

| Environment variable | Meaning |
| --- | --- |
| `GITHUB_OAUTH_CLIENT_ID` | Client id of the OAuth App. `GITHUB_CLIENT_ID` is accepted as a fallback. |
| `GITHUB_OAUTH_SCOPE` | Space-separated scopes. Default `repo workflow read:packages` (`docs/github-access.md` says why); use `public_repo` if every connected repository is public. |
| `GITHUB_OAUTH_BASE_URL` | GitHub web host for GitHub Enterprise; defaults to `https://github.com`. |

The device-flow endpoints live on the GitHub web host, while the issue API uses
`https://api.github.com` (or the connection's `apiBaseUrl` on GitHub
Enterprise). Autopilot derives the web host from `apiBaseUrl`, so an Enterprise
connection with `apiBaseUrl: https://ghe.example/api/v3` uses
`https://ghe.example/login/device/code`.

A connection that already has a manually entered token keeps working. The
Integrations tab no longer accepts a new token, but the server still honours a
stored `token` field and the `GITHUB_TOKEN` fallback for headless installs;
reconnecting with GitHub removes that project token so the connection uses the
shared OAuth account.

Credential precedence for a connection is: a `token` saved on the project row,
then the install's shared GitHub account for the connection's `apiBaseUrl`,
then `GITHUB_TOKEN`. An OAuth token saved on a project row before accounts were
shared is moved to the account the first time the account is read, so an
existing connection carries over to every project without reauthorizing.
Reconnecting clears **needs reauthorization** on every project that uses the
shared account.

### Credential lifetime and renewal

GitHub's device-flow response can carry `expires_in`, `refresh_token` and
`refresh_token_expires_in` (GitHub App user tokens do; OAuth App tokens usually
do not). Autopilot persists them with the connection. Before a sync, repository
list or claim request, an expiring access token is exchanged for a new one and
the new token/refresh token are written back to wherever the credential lives:
the shared account, or the project row for a project-level token. If the
refresh token is gone or rejected, the connection becomes
**needs reauthorization** instead of retrying a dead access token.

The connection reports exactly one authentication state:

| State | Meaning |
| --- | --- |
| `connected` | A non-expired credential is stored and the last authenticated request succeeded. |
| `needs_reauth` | GitHub rejected or invalidated the credential. Issue sync and writes stop; the board is the source of truth until it is repaired. |
| `disconnected` | No credential is stored for the project. |

The state is persisted in the integration row's `status`, so it survives a
restart. The Integrations tab, the planning board card and the task page all
show it, and all three render the same **Reconnect GitHub** action. That action
completes a fresh device-flow authorization in place: the short user code stays
on the current page, the page polls GitHub, and the surface refreshes itself as
soon as the new token is stored. A failed reconnect shows the reason and the
next step (normally: confirm Device Flow is enabled and
`GITHUB_OAUTH_CLIENT_ID` is set) without asking the user to reload.

A rejected token is never deleted on the user's behalf. It is replaced only by a
successful reconnect, and no credential is ever written to logs, error text,
HTTP responses or the client.

## Configuration

| Field | Meaning |
| --- | --- |
| `repository` | `owner/name` of the selected repository, written by the picker after it lists the account's repositories. |
| `token` | Access token stored by the OAuth flow. A legacy manual token or the `GITHUB_TOKEN` fallback is still accepted. |
| `tokenSource` | `oauth` for a device-flow token; absent or `token` for a legacy credential. |
| `oauthLogin` | Login returned by GitHub when the OAuth token was issued. |
| `oauthScopes` | Scopes GitHub granted to the OAuth token. |
| `oauthConnectedAt` | When the current authorization was completed. |
| `oauthExpiresAt` | When the access token expires, when GitHub supplied a lifetime. |
| `oauthRefreshToken` | Internal secret used to renew an expiring token; never exposed by the API. |
| `oauthRefreshTokenExpiresAt` | When the refresh token expires, when GitHub supplied a lifetime. |
| `assigneeLogin` | Login assigned when Autopilot claims an issue. Blank uses the connected account. |
| `excludeLabels` | Labels that exclude an issue from import. Case-insensitive. |
| `importIssues` | Import issues from the repository. Default `true`. |
| `exportTasks` | Create issues for local cards that have no ticket. Default `true`. |
| `autoStart` | Start an agent when a card moves to *In Progress*. Default `true`. |
| `conflictPolicy` | `local` (default) or `remote` when both sides changed since the last pass. |
| `maxIssues` | Per-pass polling cap. Default 1,000, maximum 5,000. |
| `apiBaseUrl` | Defaults to `https://api.github.com`; intended for GitHub Enterprise and tests. |

The read model exposes `hasToken`, `hasRefreshToken`, `tokenSource`,
`oauthLogin`, `oauthScopes` and `oauthExpiresAt`, plus the computed `auth`
state and `oauthMissingScopes`: the requested scopes (`GITHUB_OAUTH_SCOPE` or
`repo workflow read:packages`) the OAuth token was not granted, which the
GitHub panel asks the user to reconnect for. It never exposes the access token, the refresh token or a device code.

## Scopes

The default OAuth scope is `repo`, which can read and write issues in private
repositories. Set `GITHUB_OAUTH_SCOPE=public_repo` for an install that only
connects public repositories. A legacy credential needs the same access:

- **Classic personal access token:** `repo` for a private repository, or
  `public_repo` for a public one.
- **Fine-grained token:** *Issues* read/write and *Metadata* read, scoped to the
  selected repository.

The connected account must be able to assign issues in the repository when
claiming is enabled. GitHub rejects assignments for users who are not
assignable. A `401` response is surfaced as a token/scope error, and a
rate-limit response includes the reset time.

## Polling and limits

- The background poll runs every 60 seconds by default. Set
  `AUTOPILOT_TRACKER_SYNC_MS` (or the legacy `AUTOPILOT_LINEAR_SYNC_MS`) to
  change it, or `0` to disable polling. **Sync now** always works.
- Issues are read 100 per page, newest updated first, across as many pages as
  the cap allows. A pass defaults to 1,000 issues (`maxIssues`); when it stops at the
  cap, the connection status says so instead of silently truncating.
- GitHub's REST API is rate-limited per token (typically 5,000 requests/hour).
  A pass therefore makes roughly `ceil(issues / 100)` read requests plus one
  write per changed card. The integration does not use webhooks, so nothing is
  real-time; webhook support is intentionally out of scope.

## Exclusions

These are never imported as cards:

- Pull requests. GitHub's issues endpoint returns them too; they are detected by
  the `pull_request` field and skipped.
- Issues carrying any label in `excludeLabels`.
- Everything when `importIssues` is off.

An issue that was already imported and later gains an excluded label stops
syncing; it is not deleted from the board. Local cards are exported only when
`exportTasks` is on and they have no existing provider identity.

## Two-way sync

The board status maps to GitHub's open/closed state:

- `done` → closed, reason `completed`
- `cancelled` → closed, reason `not_planned`
- `backlog`, `planned`, `in_progress`, `in_review` → open

Title, body, state and assignment are pushed when the local side changed since
the last agreed snapshot; otherwise a remote change is pulled. A conflict is
counted and resolved by `conflictPolicy`. External closes update the card to
*Done* or *Cancelled* but never start an agent — only a move in the Autopilot
planner does that.

## Ticket delivery state

The planning card tracks delivery, not just the run:

- Starting a worker moves the card to **In Progress**.
- Opening the pull request moves it to **In Review**. The generated PR title
  carries the issue reference (`Ship onboarding (#42)`) and the body links the
  issue and ends with `Closes #42` (or `Closes owner/repo#42` across
  repositories). A PR that only delivers part of the ticket uses `Part of #42`
  instead, so a partial merge never closes the issue.
- A provider-confirmed merge moves the card to **Done**. A completed run or a
  finished workstream never does this by itself. Linear follows the same
  lifecycle with its native phrase (`Fixes ENG-123`, or `Refs ENG-123` for
  partial work).

A continued workstream keeps the source workstream's `project_task_id`, so its
branch and PR are still paired with the same planning card and issue.

When no GitHub Issues connection exists, the connection is disabled or
unconfigured, or its last sync failed, the Autopilot board is the source of
truth. A rejected or expired credential is called out as **needs
reauthorization** on the board card, the task page and the Integrations tab,
with the same in-place reconnect action; the fallback is never presented as a
healthy sync. The card, task detail and Integrations tab show the active
delivery source and the reason instead of implying that an unusable connection
owns the ticket.

## Claim and close flow

- Moving a card to **In Progress** claims the issue by assigning it to
  `assigneeLogin` (or the connected OAuth account) before the agent is queued.
  If the claim fails, work is refused and the error is shown on the task.
- Moving the card to **Done** closes the issue as completed; **Cancelled**
  closes it as not planned. Moving it back to an open column reopens it.
- Merging a paired pull request also closes the issue through GitHub's own
  closing keyword; the next poll moves the card to *Done*.

## Branch and pull-request pairing

A workstream created for a GitHub-backed task gets an issue-numbered branch:

```text
agent/gh-42-ship-onboarding-abcde
```

The workstream also records `external_source = github` and
`external_id = owner/repo#42`. When Autopilot opens the pull request, the title
carries the reference and the body gets a provider-native closing phrase:

- same repository: `Closes #42`
- another repository: `Closes owner/repo#42`
- a PR that only delivers part of the ticket: `Part of #42` (Linear: `Refs KEY`)

That keeps the branch, the pull request and the issue paired without parsing
free-form PR text. Linear-backed tasks keep their original branch shape and use
`Fixes KEY` in the PR body. Continuing a workstream preserves the
`project_task_id`, so a follow-up PR still closes or references the same ticket.

## Not in scope

No webhooks, no GitLab/Bitbucket issue sync, and no multi-repository sync for one
connection. The forge/change-request providers are separate from issue trackers.

## In-app bug reports

The **Report bug** button in the native status bar files an issue on
`kadima-tech/autopilot` from any screen. The API (`POST /api/bug-reports`,
`apps/server/src/plugins/github/bug_report.rs`) creates the issue server-side with the
install's own GitHub credential — `GITHUB_TOKEN`, `GH_TOKEN` or `gh auth token`,
the same one used to open pull requests — so no token reaches the client.

The issue body carries an `<!-- autopilot:bug-report v1 -->` marker, the
description, the screen context the dialog previews (view, selection, commit,
runtimes and harnesses, environment, recent client errors) and the raw JSON.
The `bug` label is created if missing; if it cannot be applied the issue is
filed without it and the dialog says so.

Screenshots never go to GitHub: the repository and its issues are public. The
API submits the image to the private bug report store, an endpoint in
autopilot-web backed by a private bucket, and the issue links the stored copy
(`docs/bug-report-store.md`). Submitting is open; reading needs the store's
read key. When work starts from the issue, the control plane downloads the
screenshot with that key and attaches it to the run, as it does for images on
GitHub. Without a store, or when the store fails, the issue is filed without the
screenshot and the dialog says why. The native app captures the window before
the dialog opens; there is no browser capture path.

| Variable | Meaning |
| --- | --- |
| `AUTOPILOT_BUG_REPORT_REPO` | Target `owner/name`. Default `kadima-tech/autopilot`. |
| `AUTOPILOT_BUG_REPORT_DRY_RUN` | `1` builds and returns the issue body without calling GitHub or the store. |
| `AUTOPILOT_BUG_REPORT_STORE_URL` | Base URL of the private screenshot store (`https://`, or `http://` on loopback). Unset: no screenshots are kept. |
| `AUTOPILOT_BUG_REPORT_READ_KEY` | The store's read key, for downloading screenshots into runs. Keep it in the project vault's `.env`. |

The credential needs `repo` (classic) or, fine-grained, **Issues: write** on
the target repository.
