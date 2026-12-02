# A Windows PC as an Autopilot runtime

A Windows PC on the same network as the control plane can run the worker and
take work like a Mac or Linux runtime. It joins through the usual enrollment:
the worker presents the shared enrollment token, the control plane lists it as
pending, and you approve it under **Settings → Computers**. There is no second
pairing flow.

This page has three parts: what the worker assumed about the OS and what
changed, the setup steps to run on the PC, and what this install still does
not do on Windows.

Out of scope here: the native app on Windows, choosing a runtime for a run
automatically, and installing other software on the PC for you.

## Discovery: what assumed macOS or Unix

Checked in `apps/worker`, `apps/worker/kit`, the harness crates and
`crates/platform`. The worker already compiled for `x86_64-pc-windows-msvc`;
the problems showed up at run time.

| Area | Before | Now |
|---|---|---|
| Build | Compiled; clippy failed on Windows from unused OpenShell code | Clean with `-D warnings` (`pnpm worker:check-windows`). CI cross-builds, lints and uploads the `.exe` from Linux (`worker-windows` job) |
| `PATH` for harnesses and the `autopilot` tool | Split and joined with `:`, which breaks `C:\…` entries, so the harness had no usable `PATH` | `paths::split_path_list` / `join_path_list` use `;` on Windows |
| Finding executables | Looked for a file named exactly `claude`, never `claude.exe` or `npm.cmd`, so every harness showed as missing | `which_all` resolves through `PATHEXT` and skips npm's extension-less shell shim, which Windows cannot start |
| The `autopilot` command a run calls | A `#!/bin/sh` script only | Also `autopilot.cmd` for cmd and PowerShell; the shell script still works in Git Bash, which Claude Code's Bash tool uses |
| Process stop | `TerminateProcess` on the direct child, which left node running behind an npm `.cmd` shim | `taskkill /T /F` ends the whole tree (`process::terminate`, shared with the Codex app-server) |
| Long prompts | Claude's system prompt passed as an argument; Windows command lines stop at 32,767 characters (8,191 through a `.cmd`) | When it would not fit, it goes through `--append-system-prompt-file` |
| Credential links into a harness home | `symlink_file`, which needs Developer Mode or admin rights, failed silently | Symlink, then hard link (writes still reach your file), then copy |
| Machine id (one row per computer in Settings) | `/etc/machine-id` only, so none on Windows | `MachineGuid` from the registry, hashed like on the other OSes |
| Sleep guard | macOS `caffeinate`, Linux `systemd-inhibit`, nothing on Windows | PowerShell holds `SetThreadExecutionState(ES_CONTINUOUS \| ES_SYSTEM_REQUIRED)` while runs are active |
| Device key storage | Already DPAPI (CurrentUser) through `powershell.exe` | Unchanged; the key is in `%APPDATA%\autopilot\runtime-identity` |
| Shutdown | Ctrl-C; no SIGTERM on Windows | Unchanged; stopping the scheduled task ends the process |
| Git and worktrees | `git` on `PATH`; the git transport, since the PC cannot see the control plane's disk | Unchanged; needs Git for Windows. Credential helpers run in Git's bundled `sh` |
| Workspace encryption | hdiutil (macOS) and gocryptfs (Linux) only | Still neither. Checkouts are stored unencrypted and the worker logs why. Use BitLocker |
| OpenShell sandbox | No Windows build | Still unavailable; harnesses use their own sandbox |
| OS shown in Settings | The raw `win32` string | "Windows", plus a "Not available on Windows" list with the reasons |

The OS names and the "not available" reasons live in one place,
`OS_LABELS` and `PLATFORM_LIMITS` in `packages/contracts/src/computers.ts`
(read by Rust from the generated constants). The worker logs the same text
when it starts without the feature.

### Harnesses on Windows

The worker side of every harness now starts on Windows. Whether one is
*ready* depends on its CLI being installed and signed in on the PC; the
worker reports that the same way it does on a Mac (`autopilot-worker
harnesses`).

| Harness | Windows notes |
|---|---|
| Claude Code | Native Windows CLI. Install it with the native installer (`claude.exe`) rather than npm: a `.cmd` shim has the 8,191-character command-line limit. It needs Git for Windows, because its Bash tool runs in Git Bash. **This is the harness to use for the first run.** |
| Codex CLI | Has a Windows build. Its workspace sandbox on native Windows is still experimental upstream; try it only after Claude works |
| OpenCode | Has a Windows build (`npm i -g opencode-ai`) |
| Antigravity, Grok, DeepSeek (`dsh`) | Not tested on Windows. Detection reports whether the CLI is there |
| OpenShell-sandboxed runs | Not available (see above) |

## Setup on the Windows PC

Run these on the PC, in **PowerShell** (not as administrator unless a step
says so). Lines starting with `#` are comments.

### 0. What you need to know first

- Where the control plane runs, and the address the PC can reach it at:
  - **A server deployment** (docs/deployment.md): its address and the published port,
    usually `3001` (`AUTOPILOT_PORT` in the stack). The URL is
    `ws://<server-address>:3001/api/worker`, or `wss://<host>/api/worker` behind TLS.
  - **`pnpm dev` on your Mac**: the API listens only on `127.0.0.1`. Restart it
    so it listens on the network, with a token (it refuses to listen on the
    network without one):

    ```sh
    # On the Mac, in the checkout. The token must be at least 24 characters.
    AUTOPILOT_HOST=0.0.0.0 AUTOPILOT_API_TOKEN=<token> AUTOPILOT_WORKER_TOKEN=<worker token> pnpm dev
    ```

    Then allow incoming connections for it if the macOS firewall asks. The URL
    is `ws://<mac-lan-ip>:3001/api/worker` (`ipconfig getifaddr en0` prints the
    Mac's address).
- The **enrollment token**: `AUTOPILOT_WORKER_TOKEN` on the control plane, or
  `AUTOPILOT_API_TOKEN` when the worker token is not set.

### 1. Prerequisites

```powershell
# Windows 10 22H2 or Windows 11, x64. (ARM64 Windows runs the x64 build under emulation.)
winget install --id Git.Git -e            # git and Git Bash; Claude Code needs both
winget install --id OpenJS.NodeJS.LTS -e  # only for harnesses installed from npm
# Claude Code, native installer:
irm https://claude.ai/install.ps1 | iex
```

Close and reopen PowerShell so `PATH` includes them, then check:

```powershell
git --version
claude --version
```

Allow long paths, since worktrees with `node_modules` go past 260 characters.
This step needs **an administrator PowerShell**:

```powershell
New-ItemProperty -Path HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem -Name LongPathsEnabled -Value 1 -PropertyType DWORD -Force
git config --system core.longpaths true
```

Sign Claude Code in once, as the user the worker will run as:

```powershell
claude      # then /login, then /exit
```

(Or store a Claude credential in the vault from the app instead. It reaches
the PC once the PC is approved.)

Optional but recommended: turn on BitLocker for the drive that will hold the
checkouts (`manage-bde -status C:`). The worker cannot encrypt them on
Windows.

### 2. Check that the PC can reach the control plane

```powershell
$cp = "192.0.2.10"     # the control plane's address
Test-NetConnection $cp -Port 3001          # TcpTestSucceeded : True
curl.exe -s "http://${cp}:3001/api/health"  # prints JSON
```

If the TCP test fails, the control plane is not listening on the network
(step 0) or a firewall in between blocks port 3001.

### 3. Get the worker

Either:

- **Download it from CI** (no compiler needed). The `worker-windows` job of
  the *Images* workflow builds it on every push to `main` and every pull
  request. Open the latest successful *Images* run on `main` in the
  repository's **Actions** tab and download the
  `autopilot-worker-windows-x64` artifact, or use the GitHub CLI:

  ```powershell
  gh run download --repo kadima-tech/autopilot -n autopilot-worker-windows-x64 -D C:\src\autopilot-worker
  cd C:\src\autopilot-worker
  # It holds target\x86_64-pc-windows-msvc\release\autopilot-worker.exe
  # and deploy\windows\install-worker.ps1.
  ```

- **Build it on the PC**:

  ```powershell
  winget install --id Rustlang.Rustup -e
  winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
  # Open a new PowerShell, then:
  git clone https://github.com/kadima-tech/autopilot.git C:\src\autopilot
  cd C:\src\autopilot
  cargo build --release -p autopilot-worker
  # The worker is target\release\autopilot-worker.exe
  ```

See what the worker finds on this PC:

```powershell
.\autopilot-worker.exe harnesses
# ready    Claude Code  2.x.x  (C:\Users\you\.local\bin\claude.exe)
```

If Claude shows as `missing`, fix that before going on: open a new
PowerShell and check `claude --version`.

### 4. Install it and keep it running

```powershell
# From the downloaded artifact or the checkout; give -Worker the .exe path you have
# (artifact: .\target\x86_64-pc-windows-msvc\release\autopilot-worker.exe).
Unblock-File .\deploy\windows\install-worker.ps1   # needed for a downloaded copy
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-worker.ps1 `
  -Worker .\target\release\autopilot-worker.exe `
  -ControlUrl ws://192.0.2.10:3001/api/worker `
  -RuntimeId rt_windows_pc `
  -RuntimeName "Windows PC"
```

It asks for the enrollment token once. Then it:

- copies the worker to `%LOCALAPPDATA%\Autopilot\bin\autopilot-worker.exe`,
- stores the token in `%LOCALAPPDATA%\Autopilot\runtime-token`, readable only by
  you (the worker reads it through `RUNTIME_TOKEN_FILE`),
- writes `%LOCALAPPDATA%\Autopilot\run-worker.ps1`, which sets `CONTROL_URL`,
  `RUNTIME_ID`, `RUNTIME_TOKEN_FILE` and `AUTOPILOT_WORKER_DATA_DIR`
  (default `C:\autopilot\<runtime id>`) and starts the worker,
- registers the scheduled task **Autopilot Worker**: it starts when you sign
  in, restarts the worker a minute after it exits, has no time limit and
  keeps running on battery. It starts the task straight away.

The worker runs as you, not as a Windows service: its key is protected with
DPAPI for your account, and Claude's sign-in is in your profile.

To start it at boot without anyone signed in, add `-AtStartup`. It asks for
your Windows password, which Task Scheduler keeps.

Also stop the PC sleeping while idle, if it should always take work. (The
worker already keeps it awake while a run is going.)

```powershell
powercfg /change standby-timeout-ac 0
```

### 5. Approve it

The log is `C:\autopilot\<runtime id>\worker.log`:

```powershell
Get-Content C:\autopilot\rt_windows_pc\worker.log -Tail 20
# identity fingerprint rtfp-xxxx-…
# connected
# registered as rt_windows_pc (worker protocol v…)
# approval pending for fingerprint rtfp-xxxx-…; approve this runtime in the Autopilot app …
```

On the Mac, open **Settings → Computers**. The PC is listed as
*Waiting for approval*, with **Windows · x64**. Check that the fingerprint
under **Details** matches the log, then **Approve**. The log then says
`approved (fingerprint …)`. Settings shows *Takes work with Claude Code* and a
**Not available on Windows** list (encrypted workspace, OpenShell sandbox).

### 6. One low-risk run

Runtimes are not chosen per run yet, so for this test make the PC the only
runtime that can take work:

1. Stop the other workers for a moment and leave the control plane running:
   - **Cluster**: set `AUTOPILOT_WORKER_REPLICAS=0` in the stack and stop any
     Mac running `pnpm dev` in remote-worker mode.
   - **`pnpm dev` on the Mac**: it always starts a local worker, so stop it and
     start the control plane on its own, from the checkout:

     ```sh
     cargo build -p autopilot-server
     AUTOPILOT_HOST=0.0.0.0 AUTOPILOT_API_TOKEN=<token> AUTOPILOT_WORKER_TOKEN=<worker token> \
       DATA_DIR=.data PORT=3001 target/debug/autopilot-server
     ```
2. In the app, start a small task with **Claude Code** on a scratch project,
   for example "Add a line to README.md saying this run was made on Windows".
3. Watch the PC's log: `Get-Content C:\autopilot\rt_windows_pc\worker.log -Wait`.
4. When the run finishes, open it in the app. In the run's context
   (the **Run** inspector tab), **Computer** shows the PC's name
   (`Windows PC`, or `rt_windows_pc` when no name was given).
5. Start your other workers again.

### Update, stop, remove

```powershell
# Update: run the installer again with the new .exe (the token and key are kept).
Stop-ScheduledTask -TaskName "Autopilot Worker"     # stop
Start-ScheduledTask -TaskName "Autopilot Worker"    # start
powershell -ExecutionPolicy Bypass -File .\deploy\windows\install-worker.ps1 -Uninstall
```

`-Uninstall` keeps the checkouts and the device key. Delete
`%APPDATA%\autopilot\runtime-identity` too and the PC enrolls as a new key
that needs approving again.

## Building for Windows

- **From macOS or Linux**: `pnpm worker:check-windows` runs clippy with
  `-D warnings` for `x86_64-pc-windows-msvc` over the worker crates and
  `autopilot-platform`. It needs rustup with the target
  (`rustup target add x86_64-pc-windows-msvc`) and clang. It type-checks and
  does not link: `ring`'s C files are compiled against stub headers, because
  the Windows SDK is not there.
- **In CI**: the `worker-windows` job in `.github/workflows/images.yml`
  cross-builds on the same Linux runner as the other jobs, with
  [cargo-xwin](https://github.com/rust-cross/cargo-xwin): clang and lld link
  against the MSVC CRT and Windows SDK it downloads (accepting Microsoft's
  license for them). It does a release build and clippy, both gating, and
  uploads the `.exe` as `autopilot-worker-windows-x64`. Publishing waits for
  it. The test suite does not run on Windows anywhere yet. To build the same
  way locally: `cargo install cargo-xwin`, then
  `cargo xwin build --release -p autopilot-worker --target x86_64-pc-windows-msvc`
  (needs clang, lld and llvm).
- **On the PC**: `cargo build --release -p autopilot-worker` (step 3).

## Troubleshooting

| Log line or symptom | Cause |
|---|---|
| `socket error: …` / `disconnected, retrying in 2s` | The PC cannot reach `CONTROL_URL` (step 2) |
| `control plane error: invalid runtime credentials` | Wrong enrollment token. Delete `%LOCALAPPDATA%\Autopilot\runtime-token` and run the installer again |
| `could not load the runtime identity` | DPAPI failed. The worker must run as the same user who installed it |
| Settings shows *Takes work, but no harness is installed and ready yet* | Run `autopilot-worker.exe harnesses` as the same user. The task's user must have Claude on `PATH` and signed in |
| `Filename too long` from git | Long paths are off (step 1), or `-DataDir` is too deep |
| A run stops with "batch file arguments are invalid" | The harness is an npm `.cmd` shim. Install its native `.exe` |

## Facts this setup assumed

The PC could not be reached while writing this. The steps assume the
following; if one is wrong, adjust the matching step:

1. Windows 10 22H2 or 11 on x64, and you can install software as its user.
2. The control plane's LAN address and port, and whether it is the cluster or
   `pnpm dev` on the Mac (step 0).
3. Claude Code is the harness for the first run, signed in on the PC or
   through a vault credential.
4. Whether the PC stays signed in (logon task) or should start at boot
   (`-AtStartup`).
5. Whether BitLocker is on for the data drive.
