# Bug report screenshots: the private store

The bug reporter (`apps/server/src/plugins/github/bug_report.rs`) files reports as issues on
`kadima-tech/autopilot`, which is public. Screenshots must not be readable by
everyone, so they are not put on GitHub. They go to a private store, and the
issue links the stored copy.

## How it works

- The store is an endpoint in autopilot-web (private repository) backed by a
  private bucket. Its base URL is `AUTOPILOT_BUG_REPORT_STORE_URL` on the API.
- **Submitting is open:** any install can file a report with a screenshot.
- **Reading needs the read key** (`AUTOPILOT_BUG_REPORT_READ_KEY`). Keep it in
  the project vault's `.env`, so every computer that runs the project's work
  has it. When work starts from an issue, the control plane downloads the
  linked screenshot with that key and attaches it to the run
  (`githubTicketImages` → `bugReportStoreImageRequest`). The key is sent only to
  the store's own address.
- Without a store, or when the store fails or answers with a URL outside its
  own address, the issue is filed without the screenshot and the bug report
  dialog shows the warning.

## The endpoint contract

autopilot-web implements this; `apps/server/src/plugins/github/bug_report_store.rs`
is the client.

```text
POST {base}/v1/bug-reports/screenshots
  content-type: application/json
  {"repository": "kadima-tech/autopilot", "title": "…", "reportedAt": "2026-12-02T10:00:00.000Z",
   "image": "data:image/png;base64,…"}           PNG, JPEG or WebP, at most 8 MB decoded
→ 201 {"id": "<opaque id>", "url": "{base}/v1/bug-reports/screenshots/<id>"}
→ 400 / 413 / 429 / 5xx {"error": "<reason>"}

GET {base}/v1/bug-reports/screenshots/{id}
  authorization: Bearer <read key>
→ 200 the image bytes, content-type image/png|jpeg|webp
→ 401 without a valid key, 404 for an unknown id
```

What the store must do: keep the bucket private (no public object ACLs or
signed links in answers), use ids that cannot be guessed, check the decoded
type and size itself, and rate-limit submissions per client.

## The old mechanism and its cleanup

Until this change, the screenshot was committed to the orphan branch
`bug-report-assets` of the public repository and linked as
`https://github.com/kadima-tech/autopilot/blob/<sha>/screenshots/…?raw=true`.
The app no longer writes or references that branch.

### What was exposed (inventory of 2026-12-02)

`node scripts/bug-report-assets-purge.mjs` regenerates this in full
(`inventory.md`, `inventory.json`) from the live repository.

- `kadima-tech/autopilot` has been **public since it was created**
  (2026-11-07), so every screenshot was publicly readable from the moment it was
  filed. 0 forks, 0 stars, 0 watchers.
- `refs/heads/bug-report-assets` at `40974f7b…`: 122 commits, 122 files, 118
  unique images (106.6 MB), filed 2026-11-11 to 2026-12-02, under
  `screenshots/<date>/`.
- No other ref holds them: of all 882 refs (branches, 10 tags, 438 pull request
  head and merge refs), none reaches a screenshot commit, and no object outside
  the branch is one of the images.
- Linked from 119 issue bodies and 5 pull request bodies (#224, #226, #229,
  #241, #317); 11 of them are open. No comment links one.
- `kadima-tech/autopilot-web` is private and has no such branch.
- Not inspected: what the images show. Treat them as having exposed whatever
  was on screen (project names, paths, hosts, ticket text).

### Plan

No history is rewritten and nothing is force-pushed: the screenshots live only
on the orphan branch, so deleting it removes them from every ref. The open
source preparation's history work is unaffected.

1. Ship this change and restart the API everywhere, so no new screenshot is
   committed (an old API would recreate the branch).
2. Dry run, which changes nothing:
   `node scripts/bug-report-assets-purge.mjs --out <dir>`. It writes the
   inventory, `plan.md` (every issue edit), `support-request.md`, and a local
   copy of every image in `<dir>/images`.
3. Withdraw the screenshots from the issues, keeping the local copies and
   leaving the branch alone (done 2026-12-02 on the user's go-ahead: 126 issue,
   pull request and comment bodies rewritten, local copies in the run's `--out`
   directory):
   `node scripts/bug-report-assets-purge.mjs --out <dir> --execute --issues-only --confirm kadima-tech/autopilot:bug-report-assets`.
4. **Only after the user confirms in the workstream**:
   `AUTOPILOT_BUG_REPORT_STORE_URL=… node scripts/bug-report-assets-purge.mjs --out <dir> --execute --confirm kadima-tech/autopilot:bug-report-assets`.
   It submits each linked image to the store and points the issue at the
   stored copy. Without a store, it replaces the image with a "withdrawn" note
   and keeps the local copy. It reads every edited body back and stops if any
   still links the branch. Only then does it delete the branch, and it checks
   the branch is gone.
5. GitHub-side retention, which deleting the branch does not cover:
   - Commits stay fetchable by SHA (`/commit/<sha>`, `/blob/<sha>/…`,
     `raw.githubusercontent.com`) until GitHub garbage-collects them, and
     camo may have cached the images. Send `support-request.md` (it lists the
     122 SHAs and the edited issues) through https://support.github.com/contact
     and ask for a purge of cached views and unreachable objects.
   - Issue edit history keeps the old bodies with the links. Once Support has
     purged the commits the links are dead. A repository admin can also delete
     each earlier revision from the issue's "edited" menu.
   - There are no forks and no pull request refs that contain the commits,
     so nothing else needs Support's help.
   - Anything already downloaded or cloned cannot be recalled.
