# Are Docker VMs (Docker Sandboxes) a good fit for Autopilot workers? (#873)

Status: research report, 2026-12-07. Recommendation: **small pilot** (see the end).
No product behaviour changes in this ticket.

*Since then (2026-12-24):* containers and virtual machines are devices that a
host makes on demand (`docs/server.md`), and OpenShell, which this report
compares with, was removed. If Docker Sandboxes is taken up, it becomes one more
driver of those devices.

"Docker VMs" here means **Docker Sandboxes**, the microVM product driven by the
`sbx` CLI (the video referenced in the ticket, "Docker made a VM?? (Docker
Sandboxes)", is about it; the page was not machine-readable, so the claims below
come from Docker's documentation, not from the video).

## 1. What they are and offer

Sources: [Docker Sandboxes overview](https://docs.docker.com/ai/sandboxes/),
[architecture](https://docs.docker.com/ai/sandboxes/architecture/),
[security](https://docs.docker.com/ai/sandboxes/security/),
[releases](https://github.com/docker/sbx-releases) (v0.55.0 at time of writing),
plus secondary write-ups such as
[OpenReplay](https://blog.openreplay.com/docker-sandboxes-coding-agents/) and
[DEV](https://dev.to/pradumnasaraf/run-ai-coding-agents-safely-with-docker-sandboxes-81g).

- Each sandbox is its own **microVM**: its own kernel, its own Docker engine and
  image cache. There is no path to the host Docker daemon, so the agent can run
  `docker build`/`docker run` without privileged Docker-in-Docker.
- Built-in agents: claude, codex, copilot, cursor, devin, docker-agent, droid,
  kiro, opencode, and a plain `shell` (from `sbx create --help`, v0.55.0).
  Custom templates (OCI images) and "kits" package tools/config.
- **Workspace modes**: direct mount (read-write, changes land on the host at
  once), *clone mode* (host repo read-only at `/run/sandbox/source`, the agent
  gets a private clone), or no workspace at all. Branch/worktree mode exists
  (`sbx run claude --branch X`).
- **Network**: all outbound TCP goes through a host-side proxy with
  deny-by-default policy (`sbx policy`); ICMP blocked, UDP off unless enabled.
  Default allow-list contains broad wildcards (e.g. `*.googleapis.com`).
- **Credentials**: a host proxy injects API keys into outbound HTTP headers; the
  VM only sees a sentinel value. Stored with `sbx secret set` (global or per
  sandbox). Subscription (OAuth) logins are done inside the VM with `/login`.
- Lifecycle: `create | run | exec | cp | stop | rm`; state persists across
  stop/start. A **cloud** variant (Docker-managed compute, pay-as-you-go, with an
  API/SDK) exists next to the local one.
- Cost: `sbx` and local compute are free, including commercial use; cloud
  compute and org-wide central policy are paid.
- Platforms: macOS on Apple silicon (this Mac Studio qualifies:
  `kern.hv_support=1`, arm64), Linux (`.deb`/`.rpm`/tarball for amd64+arm64),
  Windows. Requires hardware virtualisation, so it does **not** run inside our
  Swarm worker container or inside a VPS without nested virtualisation.

## 2. Trial

Goal: run a small worker-style task (a git repo, a shell command, a commit) in a
sandbox and time it.

What was done (on the Mac Studio runtime, with `HOME` pointed at a scratch
directory so nothing was written to the real user profile):

1. Downloaded `DockerSandboxes-darwin.tar.gz` v0.55.0 from the official
   `docker/sbx-releases` GitHub release (136 MB) and unpacked it without
   installing. No sudo, no system changes.
2. `sbx version` works (v0.55.0, ~1 s cold).
3. `sbx diagnose`: virtualisation supported, `mkfs.erofs`/`mkfs.ext4` found,
   215 GiB free; only the daemon was not running yet.
4. `sbx create shell . --name trial1` on a throwaway git repo failed with
   `error: not signed in to Docker (try: sbx login)`.

**Result: the sandbox itself could not be started.** `sbx` requires a Docker
account sign-in even for local sandboxes. Sign-in is a browser flow, or
`sbx login --username U --password-stdin` with a Docker access token. The run
had no Docker credential and must not use one that is not the project's, so the
worker task was **not** executed in a sandbox. Setup time, VM start time, and
file-system performance are therefore **not measured** here; the numbers below
for sbx are Docker's claims, not our evidence.

Problems found even without a run:

- A Docker account/token is a new prerequisite for every runtime host, and an
  unattended worker cannot do a browser sign-in. A Docker PAT would need a
  secret store entry and rotation.
- The CLI keeps state under `~/Library/Application Support/com.docker.sandboxes`
  (a daemon, `sandboxd`); a per-profile `HOME` isolates it, which matters for #250.
- The binary is a 136 MB macOS app bundle, closed-source release artifacts only.

## 3. Comparison with how workers run today

At the time (see `docs/deployment.md`): the worker spawns a
harness CLI in a per-run `git worktree` directly on the host (optionally with the
harness's own sandbox), or in a Docker Swarm container for the server
deployment, or in an NVIDIA OpenShell sandbox (Landlock/seccomp, default-deny
network) when the profile asks for it.

| | Host process (default) | OpenShell | Docker Sandboxes (`sbx`) |
|---|---|---|---|
| Isolation | harness sandbox only; often unavailable, agent loses `bash` | process-level (Landlock, seccomp, UID 1000), shared kernel | separate kernel in a microVM; strongest of the three |
| Setup | none | install OpenShell + gateway + build image | install `sbx` + Docker sign-in + build template/kit |
| Start time | instant | seconds (container) | claimed seconds; **not measured** |
| Cost | none | none | none locally; cloud is metered |
| Credentials | harness homes in the worktree, visible to the agent | copied into the sandbox, visible to the agent; network policy limits exfiltration | **proxy-injected, never in the VM** (best); but subscription logins still happen inside the VM |
| Repository | real worktree | upload/download copy, private `.git` | mount, or read-only source + private clone |
| Docker inside the run | host Docker | not available | yes, own engine |
| Platforms | all | Linux, macOS arm64 | macOS arm64, Linux, Windows |

Integration cost is the real gap. `sbx` has no library API for local sandboxes,
only a CLI, so a worker backend would shell out to `sbx create/exec/cp`, parse
output, and clean up VMs. The OpenShell integration is the template: upload or
clone, exec with line-delimited stdout so adapter parsers stay unchanged, copy
back, delete. The worker's harness adapters, the commit/PR step and the
permission-mode switch ("boundary outside the agent") carry over; the policy
generator, image build and sign-in handling are new.

## 4. Relation to #518 and #250

- **#518 (work runs on a computer that has what the task needs).** Orthogonal but
  complementary. #518 picks *which computer*; a sandbox decides *how the run is
  contained on it*. A runtime would advertise `docker-sandboxes: ready|missing|broken`
  as a capability exactly as OpenShell is reported today, and a task needing
  isolation or nested Docker would require it. Docker Sandboxes cannot satisfy
  "needs Windows/Unity/Xcode/GPU": the guest is Linux, so those tasks still need
  #518 to route to a real machine.
- **#250 (isolated profiles on one runner).** Gives execution isolation (item 5)
  and credential isolation (item 3) at the strongest level we could offer: one VM
  per run, credentials held by the host proxy keyed per profile. It does not
  replace #250's data isolation in the control plane. Per-profile `sbx` state
  (separate `HOME`/daemon) and secrets would be needed so profiles do not share
  one `sandboxd` or one global secret store.

## 5. What adoption would take

1. Spike a `docker-sandbox` runner next to the OpenShell one in `apps/worker`
   (detect `sbx`, report `ready/missing/broken`, create → copy in → exec harness →
   copy out → rm).
2. Decide the credential model: Docker PAT for the sign-in (project secret),
   and the harness API keys via `sbx secret set` per profile.
3. Provide an agent template/kit image (harness CLIs, git, node, toolchains).
4. Network policy generation analogous to the OpenShell policy; tighten the
   default wildcard allow-list.
5. Capability reporting for #518 and profile scoping for #250.
6. Measure start time, per-run overhead, virtiofs speed on large repos
   (Docker advises against network storage), and concurrent VM limits (each VM
   takes CPU/RAM; a Mac Studio runs several runs at once).

Risks: dependency on a closed, fast-moving CLI (0.x, v0.55 in this window);
sign-in requirement; no use inside container-based Swarm workers; direct-mount
mode reintroduces host-side risk (git hooks, `package.json` scripts), so clone
mode should be the only mode we use.

## 6. Recommendation

**Try on a small pilot; do not adopt yet and do not drop.** The isolation and
credential-proxy model is better than anything we have, and it is free locally.
But the trial could not run a task, there is no API beyond the CLI, and a
Docker account is a new operational dependency. OpenShell already covers the
"outside the agent" boundary on the same hosts, so the pilot should prove Docker
Sandboxes is worth a second backend, not replace it.

**Next step (separate ticket):** with a Docker account/PAT provisioned by the
owner, run the same worker task in (a) a host worktree, (b) OpenShell and (c)
`sbx` clone mode on the Mac Studio, recording setup time, start time, run time,
memory, and what the agent can see of credentials. Go/no-go for a backend
implementation depends on those numbers. Any adoption is its own ticket.
