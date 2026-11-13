# Sandboxed runs with NVIDIA OpenShell

## The problem

Autopilot drives agents by spawning a harness CLI in a per-run git worktree. The
boundary that is supposed to make that safe belongs to the harness: Codex runs
with `--sandbox workspace-write`, DeepSeek Harness with `--permission-mode
workspace-write`, and so on. Those sandboxes are not portable. They depend on
kernel facilities that are frequently unavailable or blocked on developer
machines, and when they cannot start, the agent loses `bash` — the one tool it
needs to inspect a repository, run tests, and fix what it breaks.

OpenShell moves the boundary out of the agent. The harness runs as an
unprivileged process inside an OpenShell sandbox, and the harness's own sandbox
can be turned off (Codex `danger-full-access`, DSH `danger-full-access`,
Claude `bypassPermissions`). The agent gets a real shell; the machine still gets
an enforced boundary. This is the intended direction: the platform, not the
agent, owns isolation.

## What OpenShell provides

[NVIDIA OpenShell](https://github.com/NVIDIA/OpenShell) is an open-source
runtime for autonomous agents. The parts this integration uses:

* **Sandbox** — a Linux workload with Landlock filesystem rules, seccomp, an
  unprivileged process identity, and a default-deny network.
* **Policy** — a YAML file that declares read-only/read-write paths and which
  binaries may reach which hosts and ports.
* **Gateway** — the control plane that creates, starts, and deletes sandboxes.
* **CLI** — `openshell sandbox create | upload | exec | download | delete`,
  which is the integration surface here.

OpenShell is not an agent CLI. A machine can have every harness ready and still
have no usable sandbox, so Autopilot detects and reports the two independently.

## How Autopilot uses it

```
profile: "Run inside OpenShell" = true
        │
        ▼
runtime detects `openshell` + a reachable gateway
        │
        ▼
create a detached sandbox from the configured OCI image
        │  policy: generated (or a supplied YAML file)
        ▼
upload the worktree to /sandbox/workspace
        │  symlinks to credentials are dereferenced in the throwaway upload
        ▼
exec the harness inside the sandbox
        │  stdout is still newline-delimited, so adapters' parsers do not change
        ▼
download /sandbox/workspace and mirror it back onto the host worktree
        │  `.git` is never overwritten
        ▼
the platform commits the result, as it does for every adapter
```

The worker does not mount the host worktree into the sandbox. OpenShell's file
transfer is the only path in, and the download is the only path out. A harness
that runs `git` inside the sandbox gets a private repository; the host's index
and refs are never touched.

### The uploaded repository

Autopilot's worktrees are `git worktree` checkouts, so their `.git` is a file
pointing at a shared object store outside the worktree. Uploading that pointer
would leave the harness with a broken repository. The worker replaces it with a
self-contained `git init` + baseline commit, then copies the per-run
`.git/autopilot` state (session homes, imported profile, credential links) into
the sandbox at the path the adapters already use.

### The generated policy

OpenShell's built-in policy denies all network access. That is correct for a
generic agent and useless for a coding harness: it cannot reach its model or a
package registry. The generated policy is deliberately explicit:

* Landlock: system paths read-only; `/tmp`, `/var/tmp`, `/home`, `/root`,
  `/sandbox` read-write.
* Process: UID/GID `1000`, never root.
* Network: a fixed set of model APIs, source hosts, and package registries on
  port 443, for any executable in the sandbox.

Anything else is a deliberate setting or a checked-in policy, not a silent
"allow all". Add hosts with **Extra allowed hosts**, or point **OpenShell policy
file** at a complete policy you control. The policy file is also the escape
hatch for a private model gateway, an internal registry, or a different process
identity.

## Setup

Requirements are OpenShell's, not Autopilot's: Linux or macOS on Apple Silicon,
a container runtime (Docker 28+ or Podman 5+), and a working gateway. See the
[OpenShell support matrix](https://docs.nvidia.com/openshell/latest/about/support-matrix).

The removed workbench could install it from the harness panel; the native app
does not expose that action yet (see
[`docs/workbench-removal-parity.md`](workbench-removal-parity.md)). Until it
does, run NVIDIA's installer on the runtime host. The runtime that reported the
harness downloads the installer, runs it on that machine, and reports the
result. Autopilot filters the
installer's environment (it never sees the runtime's model keys), and it never
installs OpenShell as a side effect of a probe or a run — someone has to press
the button. The control plane waits up to 20 minutes for the runtime to finish
so the panel can show the real outcome.

The same thing in a terminal:

```sh
curl -LsSf https://raw.githubusercontent.com/NVIDIA/OpenShell/main/install.sh | sh
openshell status
```

The one-click path has the installer's requirements, not extra ones: macOS
needs Homebrew, and a Linux package install needs root or passwordless sudo
because the runtime has no interactive terminal. Unsupported hosts — Intel
macOS, Windows without WSL, unusual architectures — are rejected before anything
is downloaded, with the reason shown in the panel.

Autopilot reports OpenShell as:

* `missing` — the CLI is not on `PATH`;
* `broken` — the CLI exists but cannot start or has no reachable gateway;
* `ready` — `openshell status` succeeds.

A profile that requests OpenShell is rejected at `task.create` when no online
runtime reports `ready`, instead of queueing a run that can only fail later.

### Build an agent image

The sandbox runs an OCI image, not the host's binaries. The image must contain
the harness and the tools it expects (git, node, a shell, package managers).
Build one image per toolchain, or one image with the harnesses you use:

```dockerfile
FROM node:22-bookworm

RUN apt-get update \
 && apt-get install -y --no-install-recommends git ripgrep ca-certificates \
 && rm -rf /var/lib/apt/lists/*

# The generated policy runs the workload as UID/GID 1000. Make the workspace
# writable by that user, or OpenShell's upload cannot extract into it.
RUN mkdir -p /sandbox && chown -R 1000:1000 /sandbox

# Install the harness CLI(s) your profile routes to. Example:
RUN npm install -g opencode-ai

WORKDIR /sandbox
USER 1000
```

```sh
docker build -t ghcr.io/you/autopilot-agent:latest .
```

Then set **OpenShell image** on the harness profile to that reference. The CLI
is spawned inside the sandbox by name, so it must be on the image's `PATH`; the
host's detected absolute path is intentionally not reused. Keep the image's
working directory at `/sandbox` (the OpenShell convention) and make it writable
by UID 1000: Autopilot uploads into `/sandbox/workspace` and downloads it back.

### Enable it

1. Open a harness in the sidebar and create or edit a profile.
2. Set **Run inside OpenShell**.
3. Set **OpenShell image**.
4. Optionally set **Extra allowed hosts** or a **OpenShell policy file**.
5. Select that profile when creating a task.

For a fleet-wide default, set `AUTOPILOT_OPENSHELL=1`. The image and policy can
also come from the environment:

| Variable | Meaning |
|---|---|
| `AUTOPILOT_OPENSHELL` | `1`/`true` enables the sandbox for every harness run |
| `AUTOPILOT_OPENSHELL_BIN` | Override the `openshell` executable |
| `AUTOPILOT_OPENSHELL_IMAGE` | OCI image containing the harness |
| `AUTOPILOT_OPENSHELL_POLICY` | Path to a complete policy YAML |
| `AUTOPILOT_OPENSHELL_ALLOW_HOSTS` | Comma-separated hosts added to the generated policy |

## Security notes

* **Installation is explicit and runs with a filtered environment.** The
  platform never installs OpenShell as a side effect of a probe or a run. The
  runtime executes NVIDIA's official installer with only the variables it needs
  (PATH, HOME, locale, OpenShell settings), never the model API keys in its own
  environment.
* **The boundary is outside the agent.** Autopilot automatically switches the
  harnesses it can into their permissive mode when OpenShell is active — Codex
  `danger-full-access`, Claude `bypassPermissions`, DSH
  `danger-full-access` — because a nested harness sandbox is exactly the layer
  that breaks `bash`. OpenShell, not the agent, enforces the boundary.
* **Credentials are copied, not mounted.** Per-run harness homes are uploaded
  with external symlinks dereferenced, so the sandbox can authenticate. They are
  visible to the agent inside the sandbox, which is unavoidable for a CLI that
  needs them; the network policy is what prevents exfiltration to an
  unapproved host.
* **Default-deny still applies.** Adding a model host does not let the agent
  reach arbitrary destinations. A denial is visible in the run's log; the fix
  is a narrower policy, not a wider one.
* **No host filesystem.** The host worktree is uploaded and downloaded, not
  bind-mounted, so an agent cannot write outside `/sandbox` even if its own
  tools try.

## Limitations

* The image must be built and published for the sandbox architecture. A host's
  `opencode`/`codex`/`claude` install is not available inside the sandbox.
* The harness must be able to authenticate inside the sandbox. API-key
  environment variables are passed through, and per-run config homes created by
  the adapters are uploaded. Credentials that exist only in an ambient home
  (for example DSH's desktop-account sign-in, or OpenCode data outside its
  per-run home) are not. Use an API key env var or a profile for those.
* OpenShell does not support Intel macOS; use a Linux host, Apple Silicon, or a
  remote gateway.
* The generated network allowlist is a starting point, not a complete catalogue
  of every provider. Private gateways and unusual model endpoints need a custom
  policy.
* Every run copies the worktree into the sandbox and back. That is deliberate
  isolation, not the cheapest possible loop; very large `node_modules` trees
  make it slower. The sandbox is a snapshot, so editing the host worktree while
  a sandboxed run is active is overwritten by the sync-back (the same rule that
  makes the agent's deletions real).
* Sandboxes are deleted after the run. Debugging a failed run currently means
  reading its streamed events and stderr, not attaching to a retained sandbox.
