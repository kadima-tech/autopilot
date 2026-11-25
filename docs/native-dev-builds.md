# Native dev builds and in-app updates

Every commit on `main` becomes a macOS build of the native app that you can
download and run without compiling. A running app finds newer builds, offers
them, installs them and relaunches into them.

- **Build:** `.github/workflows/native-dev.yml` runs on the Mac Studio, a
  self-hosted runner registered to this repository with the labels
  `self-hosted, macOS, ARM64, mac-studio`. GitHub-hosted macOS runners are
  not used. The job runs `scripts/native-release.mjs`. That script compiles
  the app with its version (`0.1.<build>`), build number (the workflow's run
  number, which goes up with every main build) and commit. It wraps the app
  in `Autopilot.app` (`scripts/native-bundle.mjs`, the same bundle
  `pnpm native` builds), signs it ad hoc, zips it with `ditto` and computes
  a SHA-256.
- **Publish:** the workflow publishes the zip as a GitHub **prerelease**
  tagged `dev-<build>`, named "Autopilot dev 0.1.N (sha)". It is never
  marked "latest". Stable releases are separate and never use the `dev-`
  prefix. The workflow keeps the newest 10 dev builds and deletes older
  ones.
- **Find:** the repository is private, so the app reads releases through
  the control plane. `GET /api/app-releases/dev`
  (`plugins/github/app-releases.ts`) returns the newest dev build. It uses
  the GitHub credential the API already holds for bug reports
  (`GITHUB_TOKEN`, `GH_TOKEN`, `gh auth`, or the app's GitHub connection).
  `GET /api/app-releases/assets/:id` streams the zip. Set
  `AUTOPILOT_APP_RELEASE_REPO=owner/name` to read another repository's
  builds.
- **Update:** the app runs the hourly check and "Check for Updates…" in the
  Autopilot menu (`apps/native/engineering/src/updates.rs`). The rules live
  in `autopilot_shared::app_update`. Installing works in this order:
  1. Download to Application Support and check the size and SHA-256.
  2. Unpack and check the bundle id, the build number and
     `codesign --verify --deep --strict`.
  3. Copy beside the running bundle and swap them with two renames. The
     old bundle is put back if the second rename fails.
  4. Wait for this process to exit, then start the new build against the
     same control plane.

  Any failure shows its reason, removes what was staged and leaves the
  running build as it was.

## Using a dev build

1. Open the repository's **Releases** page and download
   `Autopilot-0.1.N-macos-arm64.zip` from the newest `dev-N` prerelease.
2. Unzip it and move `Autopilot.app` to `/Applications`. Any folder you can
   write to works; the updater replaces the bundle where it is.
3. **First launch only:** the build is signed ad hoc and **not notarised**,
   so Gatekeeper blocks a downloaded copy. Control-click `Autopilot.app`,
   choose **Open**, then **Open** again. You can also run
   `xattr -dr com.apple.quarantine /Applications/Autopilot.app` once. Builds
   installed by the in-app updater are downloaded by the app itself, carry no
   quarantine flag and need no such step.
4. The app connects to the control plane at `http://127.0.0.1:3001`, so
   keep your stack running (`pnpm dev`, or the deployed one). For another
   control plane, start it from Terminal with
   `AUTOPILOT_API_URL=https://… open /Applications/Autopilot.app`, or run
   `/Applications/Autopilot.app/Contents/MacOS/autopilot-engineering --api https://…`.
   An update relaunches against the same control plane.
5. The app also starts **this computer's runtime**: the worker the bundle
   ships (`Contents/MacOS/autopilot-worker`) runs as the app's child against
   the same control plane (`ws://…/api/worker`), so the Mac takes work
   without a checkout or `pnpm dev`. It runs as `rt_local` unless
   `RUNTIME_ID` says otherwise, so a Mac that ran a worker before keeps its
   identity and approval. It presents `AUTOPILOT_WORKER_TOKEN`, else the
   app's `AUTOPILOT_API_TOKEN`, and gets the PATH of your login shell, so
   the harness CLIs resolve even when the app is opened from the Finder. It
   logs to `~/.autopilot/runtimes/rt_local/worker.log`, is started again if
   it stops, and stops when the app quits. The app starts none while
   another worker runs on the computer (it looks again every 30 s), when
   `pnpm native` launched it, for a `--capture` or `--control` run, or with
   `AUTOPILOT_LOCAL_WORKER=0`; `AUTOPILOT_LOCAL_WORKER=1` starts it even
   beside another worker.

**Autopilot → Check for Updates…** always reports a result: a newer build to
install, "You're up to date", or why the check failed. The dialog names the
running version, build number and commit. Bug reports carry the version too
(`Autopilot native/0.1.N+N`). Active runs never hold an install back. The
relaunch stops the runtime the app started, which stops that computer's
runs; workers the app did not start are left alone. A build compiled
locally (`pnpm native`) has no build number. It never polls and is never
replaced in place.

Plugins installed "on this computer" are compiled into the app by
`pnpm native`; a downloaded build carries only the built-in plugins.

## Setting up the Mac Studio runner (from scratch)

Run these steps on the Mac Studio. Autopilot's workers cannot reach that
machine. The runner is scoped to this repository only.

### 1. Toolchains

```sh
xcode-select --install          # compilers, codesign, ditto, plutil
# Rust and Node are installed by the workflow itself (dtolnay/rust-toolchain,
# actions/setup-node), so nothing else is required. Optional, to warm them:
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
```

Use a normal user account for the runner, for example the one you log in
with. Make sure it can write to its home folder.

### 2. Register the runner

Get a registration token. It is valid for one hour. Either open the
repository on GitHub, go to **Settings → Actions → Runners → New
self-hosted runner** and copy the token, or run this from any machine with
`gh` and admin rights on the repository:

```sh
gh api -X POST repos/kadima-tech/autopilot/actions/runners/registration-token --jq .token
```

Then, on the Mac Studio:

```sh
mkdir -p ~/actions-runner && cd ~/actions-runner
curl -o runner.tar.gz -L https://github.com/actions/runner/releases/download/v2.338.2/actions-runner-osx-arm64-2.338.2.tar.gz
tar xzf runner.tar.gz && rm runner.tar.gz
./config.sh \
  --url https://github.com/kadima-tech/autopilot \
  --token <REGISTRATION_TOKEN> \
  --name mac-studio \
  --labels mac-studio \
  --work _work \
  --unattended --replace
```

`config.sh` adds `self-hosted`, `macOS` and `ARM64` itself. Together with
`mac-studio` these are the four labels the workflow targets. Check a newer
runner version on <https://github.com/actions/runner/releases>; the runner
also updates itself.

### 3. Start on boot, reconnect after a reboot

`./svc.sh install` creates a LaunchAgent, which starts only after that user
logs in. To start the runner at boot with nobody logged in, install it as a
LaunchDaemon that runs as your user instead. Replace `YOU` with the account
name:

```sh
sudo tee /Library/LaunchDaemons/com.kadima.actions-runner.plist >/dev/null <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.kadima.actions-runner</string>
  <key>UserName</key><string>YOU</string>
  <key>WorkingDirectory</key><string>/Users/YOU/actions-runner</string>
  <key>ProgramArguments</key><array><string>/Users/YOU/actions-runner/run.sh</string></array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>HOME</key><string>/Users/YOU</string>
    <key>PATH</key><string>/Users/YOU/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>/Users/YOU/actions-runner/launchd.log</string>
  <key>StandardErrorPath</key><string>/Users/YOU/actions-runner/launchd.log</string>
</dict>
</plist>
PLIST
sudo launchctl bootstrap system /Library/LaunchDaemons/com.kadima.actions-runner.plist
```

If the runner was installed with `./svc.sh install` before, remove that
first with `./svc.sh uninstall`, so two copies do not run. To stop the
daemon, run
`sudo launchctl bootout system/com.kadima.actions-runner`.

Also set **System Settings → Energy → Start up automatically after a power
failure** and prevent automatic sleep, so the machine comes back and stays
reachable.

### 4. Verify

```sh
# The runner is online with its labels:
gh api repos/kadima-tech/autopilot/actions/runners \
  --jq '.runners[] | "\(.name) \(.status) \([.labels[].name] | join(","))"'
# → mac-studio online self-hosted,macOS,ARM64,mac-studio

# A job lands on it: run the workflow by hand and watch it.
gh workflow run native-dev.yml --ref main
gh run watch "$(gh run list --workflow native-dev.yml --limit 1 --json databaseId --jq '.[0].databaseId')"
# The "Runner" step prints "runner: mac-studio (macOS ARM64)".

# The build was published:
gh release list --limit 3        # dev-N, marked Pre-release
```

To check reboots, restart the Mac Studio without logging in, wait a minute
and run the first command again. It should report `online`.

## Signing

Dev builds are signed **ad hoc** today. There is no Developer ID
certificate or notarisation credential in CI, which is why a manual
download needs the first-launch step above. With a Developer ID
Application certificate and an App Store Connect API key (or an
app-specific password) as repository secrets, `native-release.mjs` can sign
with the hardened runtime and `xcrun notarytool submit --wait` the zip. The
updater's checks need no change, because `codesign --verify` accepts either
signature.
