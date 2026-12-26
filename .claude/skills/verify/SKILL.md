---
name: verify
description: Drive Autopilot the way a user does and capture proof. Starts a disposable control plane (Rust server, optional worker) on its own port and data dir, then runs the native Rust app (apps/native) against it, by flags, keyboard and its --control channel, saving screenshots, API reads and a transcript. Use to prove a UI or API change works in the real app, to reproduce a user-visible bug, or to take screenshots for a PR.
---

# Verify Autopilot

The user surface is the native macOS app (`apps/native`, GPUI). It reads and writes the control plane (`apps/server`) over HTTP; writes are `POST /api/commands`. Everything below runs through one helper:

```sh
V=.claude/skills/verify/scripts/verify.mjs   # from the repo root; node, no install step
```

Each instance has a name. Its state is `.data-verify/<name>/` and its evidence is `.data-verify-evidence/<name>/`; both are git-ignored (`.data-*/`). Use a fresh name per task (`verify-<topic>`). Never drive an instance you did not start, and never point the app at the user's own stack on port 3001.

## Launch

Run `up` as a background process (it stays in the foreground as the stack's parent, and the stack stops when it exits):

```sh
node $V up <name> [--port 3055] [--worker]
```

- Ready when it prints `verify: ready http://127.0.0.1:<port> …`. That line comes only after `/api/health` answers and the first boot has seeded the `Notes API` project (`proj_notes`, a local git repo under the data dir), so the instance is usable, not just listening.
- It refuses a port that is in use or a name that is already running. It builds `autopilot-server` first; the first native build takes 5-10 minutes cold, later ones seconds.
- Default is the server alone: tasks you create stay `queued` and no agent runs, which is what most UI checks want. `--worker` runs `scripts/dev.mjs` instead (server + this checkout's worker) for features that need a runtime (runs, terminals, Computers). The helper isolates that worker: it is this server's `rt_local`, with its own data, key dir and file key store, and `AUTOPILOT_WORKER_AUTO_UPDATE=0` (without it the worker can `git pull` and reset this checkout). A worker can start real coding agents on tasks; only use `--worker` when the feature needs one.
- Teardown: `node $V down <name>` (see Cleanup). Killing the background `up` process also stops the stack.

## Doctor

```sh
node $V doctor <name>
```

Read-only. Exit 0 and `doctor: ok` means: the instance's own process listens on its port, `/api/health` answers, the instance was started from the current `HEAD` (it says so when you have moved on and must restart), and with `--worker` its runtime is online. It prints the API URL, data dir, projects and evidence dir. Run it first whenever anything looks off.

## Drive

Three ways in, from most to least stable. Prefer the first that reaches the feature.

1. **Flags, one capture.** The app opens on a screen and writes a PNG of its own rendered frame (works with the screen locked, no Screen Recording permission, window never shown):
   ```sh
   node $V shot <name> <file.png> [--screen projects|planning|engineering|design|settings] [--workstream ws_…] [--tab activity|changes] [--open-new-task] [--open-task ptask_…] [--open-settings SECTION] [--open-usage] [--window-size 1320x861] [--shell classic|tree]
   ```
2. **API.** Create the state a screen needs, and read back what a user action stored:
   ```sh
   node $V command <name> projectTask.create '{"projectId":"proj_notes","title":"…","status":"planned"}'
   node $V api <name> GET /api/snapshot          # projects, workstreams, runtimes
   ```
   Command payloads: `docs/portal/reference/commands.md`. Routes: `docs/api/*.yaml`. Creating fixtures through the API is fine; proving a user action through it is not.
3. **A scripted session.** `drive` starts the app with `--control` and `AUTOPILOT_NATIVE_TEST_INPUT=1`, waits for its `ready` line, plays a JSONL journey, quits it, and writes `<journey>.transcript.txt` to the evidence dir:
   ```sh
   node $V drive <name> .claude/skills/verify/journeys/quick-capture.jsonl [app flags]
   ```
   One step per line (`#` lines are comments):
   - `{"wait": 1500}`: let the view load or settle. Start every journey with about 3000 ms.
   - `{"show": "planning"}` or `{"show": "engineering", "workstream": "ws_…"}`: switch screens.
   - `{"keys": "cmd-k"}`: GPUI keystrokes, space-separated (`enter`, `escape`, `cmd-enter`, `cmd-shift-m`).
   - `{"text": "…"}`: type into the focused field.
   - `{"capture": "step.png"}`: PNG into the evidence dir.
   - `{"api": ["GET", "/api/note-captures"], "save": "after.json"}`: read state mid-journey.
   - `{"click": [x, y]}`, `{"scroll": [x, y, dy]}`, `{"drag": [x, y, toX, toY]}`: window points (a capture's pixels ÷ 2 at the default 1320×861 window). Last resort: there is no accessibility tree to target, so a click breaks when layout moves. Reach things with `show`, flags and shortcuts first.

   Stable handles: `cmd-k` search palette (type a project or workstream name, `enter` opens it), `cmd-n` New task (`cmd-enter` creates it; plain `enter` does not), `cmd-shift-m` quick capture (`enter` files it), `cmd-,` Preferences, `escape` closes an overlay. Switch screens with `show`, not shortcuts (docs/architecture/03-native-surfaces.md mentions ⌘1-⌘3, but the code binds none). Journeys in `journeys/` are proven examples; copy one and change it.

The feature map in `features/` says how to reach and prove each user-facing feature. Read `features/README.md` before driving.

## Evidence

Everything lands in `.data-verify-evidence/<name>/`: captures, saved API reads and journey transcripts (every message sent to the app and its last 40 stderr lines).

- Exercise the user path: keys, text and screens in the app. A command posted by the helper is setup, not proof that the UI does it.
- Capture the action and its result: the typed or open state before submitting, and the state after.
- Prove the side effect with a second read: an `api` step after the action (the note in `/api/note-captures`, the workstream in `/api/snapshot`). A screenshot alone does not show what was stored.
- A capture that would be blank fails with no file written; a `capture note:` line on stderr says what the image does not show. Put that in your report.
- Look at every image before you cite it.

## Cleanup

```sh
node $V down <name>
```

Stops only what this instance started (its `up` process and the child's process group, never by name) and deletes `.data-verify/<name>/`. The evidence dir is never touched: `down` prints its path and file count. Delete `.data-verify-evidence/<name>/` yourself once the evidence has been attached or reported. Run `down` after every failed attempt too, so no stack keeps a port.

## Gotchas

- During `drive` the window floats above other apps (macOS stops drawing an occluded window, so test input needs it on top). `shot` never shows a window.
- The app's own state (open tabs, last screen) is kept per instance in `.data-verify/<name>/native-state.json`, so one journey's navigation carries into the next on the same instance. The palette journey opening `Notes API` makes later `--screen planning` open on that project's tab.
- `pnpm dev`, `pnpm native` and `.env` belong to the user's own stack. The helper calls the binaries directly with its own env and empties the tokens and addresses of a remote control plane, so nothing reaches a remote control plane.
- `CARGO_TARGET_DIR` is respected; by default builds go to the repo's `target/`.
