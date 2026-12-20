# Rattle migration: investigation and phased plan for the core layer

A read-only investigation into porting Autopilot's core layer to Rattle
(`anthropics/rattle`). Nothing in Autopilot changed. Rattle was cloned outside
the checkout and read there. It is not a dependency, a submodule or a link of
this repository. Rattle was read at commit `3237c149` ("Initial release");
Autopilot at `d401f2aa`.

The core layer, as the ticket defines it: the Vault, the permission-granting
layer, agent harness integrations, leases (with the run and fence core), and
computer access.

**Verdict.** A full port with a switch-over at each phase is **not possible
with Autopilot's current platforms**. Rattle builds only x86-64 Linux
executables. Today the control plane and the worker ship for macOS on arm64
(the usual setup, everything on one Mac), Windows x64 and Linux amd64/arm64.
The native app is macOS. What *can* switch over is pure decision logic that
only the control plane runs, and only if that logic runs on x86-64 Linux. The
plan below starts with a gate and a pilot (phases G and C1). It names the
decisions the user must make before anything past C1 is ticketed. Worker-side
phases (harnesses and most computer access) are blocked until Rattle supports
macOS and Windows, or until Autopilot stops running its core there.

---

## 1. What Rattle is

### The language

- A **Rust-like, dependently typed language**. Syntax, type system, MIR and
  standard library follow Rust's. Its borrow checker follows Polonius.
  Functions carry `requires`/`ensures` contracts written in **AnTT**, a cubical
  type theory and proof assistant in the same repository.
- **End-to-end verification.** Contracts become proof obligations over MIR.
  The routine ones are discharged automatically, the rest by tactic or by a
  hand-written proof. A verified backend carries the theorem down to the
  executable's bytes, against a formal model of x86-64 and Linux. `unsafe`
  is verified too: a verified program with no foreign code has no undefined
  behaviour.
- **Self-hosted.** The compiler is written in Rattle and bootstraps from AnTT,
  which is built with Cargo.
- **Status.** "Research preview. Not maintained and not accepting
  contributions." It is not security audited. The README says not to use it
  in production, and both Rattle and AnTT have known soundness holes. Apache
  2.0.

### How it relates to Rust

| Rust | Rattle |
|---|---|
| Affine types | **Linear by default.** A value must be consumed unless its type derives `Drop`. |
| Overflow and bounds checked or wrapping | Each `+`, `[i]` or `as` is a **proof obligation**. No run-time check. |
| Panics unwind | **Panics abort** (`SIGILL`), with no destructors. |
| `str`, `[T]`, `dyn` are unsized | Every type has a size. `&[T]` and `Box<dyn T>` are library structs. |
| Monomorphization | Optional. Generics may be compiled once, Swift-style. |
| Proc macros, build scripts, crates.io | **None.** Bazel only, monorepo-style, no package registry. |
| Async runtime (tokio) | Futures and pinning exist, but there is no executor. |
| Edition 2015–2024 code | A **Rust dialect** (`.rs` files, or `#![dialect(Rust)]`) compiles ordinary Rust with checked operations. You get memory-safety proofs, often with no manual effort. |

The standard library has collections, `fs`, `io`, threads, locks, TCP/UDP and
DNS. It **cannot start a process**. It has no TLS, no cryptography, no
Postgres client, no JSON/serde and no HTTP, and `os::linux` has only some
system calls (no `mmap`, no `io_uring`). Most of it is proven memory safe.
Functional contracts are partial.

**Target: x86-64 Linux only** (x86-64-v3 with AVX2, Linux 6.18 semantics,
statically linked musl, no glibc). The README lists more targets, kernel
use, Windows/macOS-style hosts and "incremental adoption within an existing
Rust crate graph" as **open questions**.

### What it can interoperate with

| Mechanism | What it gives | What it costs |
|---|---|---|
| **`extern "C"`** imports, exports and callbacks | `repr(C)` structs, scalars, pointers, slices (as pointer plus length) | Each foreign contract is an **unchecked axiom**. One false axiom voids every guarantee, memory safety included. |
| **`extern "Rust"`** (`#[rust_path]`, `#[rust_name]`) | Rattle calls Rust functions. Types cross as **opaque boxes**, `&str`, scalar slices or scalars. `rattle shims` writes Rust stubs so rustc checks names and types. | Same axiom rule. No generics, no structs by value, no futures across the boundary. |
| Linking | Foreign code is linked into an *image* by the system tools (rustc for Rust, from a `#![no_main]` root). Rattle's linker then adds the Rattle program. | **Rattle owns `main`.** A Rattle program that foreign code calls into must be built with `proved = False`. Rust cannot host a *proved* Rattle library in its own binary. |
| Shared types | Only `repr(C)` layouts or opaque handles | `autopilot-contracts` types use serde and the `#[contract]` proc macro, which Rattle cannot compile. Types are shared by an agreed wire format, not by code. |
| Gradual port | (a) The Rust dialect for code moved over unchanged. (b) A **separate Rattle process** behind a pipe or socket protocol, which needs no FFI. | (a) is unverified until contracts are added. (b) is the only arrangement that keeps a full proof, and it runs only on x86-64 Linux. |

**What this means for Autopilot.** An in-process, crate-by-crate port inverts
the binary: Rattle would have to own `main` and call tokio, axum, sqlx,
reqwest, rustls and the RustCrypto crates as axioms. The verified part would
then be little more than glue. The arrangement that keeps a full proof is a
**Rattle sidecar process**: a long-lived x86-64 Linux executable with no
foreign code, which the Rust server talks to over stdin/stdout with a small
binary or line protocol. Rust keeps all I/O (HTTP, Postgres, websockets,
processes). Rattle computes the decisions. Every phase below uses that shape.

---

## 2. The core layer in Autopilot today

Lines are approximate (`wc -l`). The core spans four crates and the server.

### 2.1 Vault

| Where | What |
|---|---|
| `crates/contracts/src/harness_credentials.rs` | Vault crypto: XChaCha20-Poly1305 ciphertexts (`encrypt_harness_credential`, `decrypt_harness_credential`, with the fixed associated data `CREDENTIAL_AAD`, `"autopilot.harness-credential.v1"`); X25519 sealed boxes (`seal_bytes_for_recipient`, `open_sealed_vault_key`, `sealed_box_public_key`). Used by the **native app, the worker and the server**. |
| `crates/contracts/src/project_vault.rs` | Project-vault files: `project_vault_aad` builds the associated data that binds a file's ciphertext to `PROJECT_VAULT_AAD`, the project id, the repository id and the path. Also wire types and path rules. |
| `crates/contracts/src/vault_settings.rs`, `credential_files.rs` | Wire types and rules (limits, paths) |
| `apps/server/src/domain/vault.rs` (349), `project_vault.rs` (355), `harness_credentials.rs` (464), `credential_files.rs` (314), `project_mcps.rs`, `credential_broker.rs` + `credential_broker/mint.rs` (1,220) | Control plane: stores ciphertext, refuses absolute or `..` paths, enforces size limits, rotation, audit, and broker accounts. **It also does crypto with plaintext** (see below). |
| `apps/worker/src/vault.rs` (174), `credential_files.rs`, `identity.rs` (126) | Worker: unseals the vault key with its X25519 device key, decrypts lease credentials, redacts secrets from output |
| `apps/worker/src/workspace_vault.rs` (863) | Encrypted workspace volume: `hdiutil` sparsebundle on macOS, gocryptfs on Linux, none on Windows |
| `crates/platform/src/secret_store.rs` (356) | Keychain, libsecret, DPAPI and file stores for device keys |

Crypto runs on both sides of the boundary. The native app and the workers
(macOS, Windows and Linux) encrypt, unseal and decrypt. The control plane does
too, in three places:

- **Broker minting.** `credential_broker/mint.rs` opens the broker vault key
  (`open_broker_vault_key`, which calls `open_sealed_vault_key`), then
  decrypts cached access tokens and refresh tokens (`read_cached_token`,
  `refresh_under_lease`) and encrypts the rotated tokens
  (`encrypt_harness_credential`). The server holds the vault key and the
  token plaintext while it mints.
- **Credential files.** `credential_files.rs` loads a stored credential value
  and seals it to the run's computer with `seal_bytes_for_recipient`.
- **MCP secrets.** `project_mcps.rs` seals MCP secret plaintext to the
  runtime the same way.

So vault crypto is control-plane code as well as client code. It runs wherever
`autopilot-server` runs, which under D1 (a) is an x86-64 Linux control plane.

### 2.2 Permission-granting layer

| Where | What |
|---|---|
| `crates/contracts/src/restricted_operations.rs` (613) | `restricted_operations()`, `shell_restriction`, `target_restriction`, `credential_path`. Pure string policy, with a test of example commands per rule. **Used only by the server.** |
| `crates/contracts/src/tool_approval.rs`, `github_access.rs`, `investigate.rs` | `parse_shell`, GitHub intercepts (`expanded_commands`, `gh_only_reads`), live-system command effects. The decision functions are server-only. Labels and constants are also used by the native app. |
| `apps/server/src/domain/tool_approvals.rs` (302), `tool_approval_policy.rs` (92), `approvals.rs` (117), `approval_resolution.rs` (362) | Decision order for each tool call (external GitHub write → intercepted operation → restricted operation → allow → MCP rules), plus approval rows and their resolution |
| `apps/server/src/domain/workstream_permissions.rs` (107), `access_grants.rs` (695), `access_grant_store.rs`, `access_inventory.rs`, `mcp_access.rs` (341) | Per-workstream permission areas, environment grants and writes, MCP client scopes and tokens |

The boundary into this layer is narrow. The harness hook (`autopilot approval
hook`) posts a tool call, and `request_tool_approval` returns a `ToolAnswer`.
Everything after the database read is a pure function of (tool, input, run
scope, project rules).

### 2.3 Agent harness integrations

| Where | What |
|---|---|
| `plugins/harness-*/definition.json` | Harness declarations as data (`HarnessDefinition`), compiled into the server by `apps/server/build.rs` |
| `apps/worker/kit/src/harness.rs` (133) | `WorkerHarness` trait: `run`, `account`, `usage`, `models`, `helper` |
| `apps/worker/kit/src/{process,run,tools,mcp,openshell,sandbox,broker,git}.rs` (about 4,000) | Spawning harness CLIs (tokio process), limits and timeouts, Windows command-line limits, OpenShell sandboxes, MCP config, credential broker |
| `apps/worker/plugins/harness-{claude,codex,opencode,grok,antigravity,dsh}` | One crate per harness |
| `apps/server/src/domain/harness_{resolver,instances,profiles,session}.rs` (about 1,450) | Availability, profile and instance resolution, model selection |

This layer is mostly process orchestration and parsing of each CLI's output,
on the user's machines.

### 2.4 Leases, run and fence core

| Where | What |
|---|---|
| `apps/server/src/domain/workstream_grant.rs` (1,066) | `claim_run`: claims a candidate and `insert into leases` with `epoch = max + 1` |
| `apps/server/src/domain/lease_fence.rs` (369) | `fence_lease`, `fence_lease_ending`, `heartbeat`, `expire`, `recover`, `adopt`. **The fence is a conditional SQL `update`** (`id`, `run_id`, `epoch`, `runtime_id`, `status = 'active'`, `expires_at > now()`). |
| `apps/server/src/domain/worker_hub.rs` (1,783) | Worker sockets, `fenced`/`run_message`, `complete_run`, `recover_leases` |
| `apps/server/src/domain/run_completion.rs` (819), `run_checkpoint.rs` (318), `dispatch.rs` (302) | Completion capture, checkpoints, slots |
| `crates/contracts/src/worker_protocol.rs` (530) | Lease, heartbeat, event, complete and error messages |
| `apps/worker/src/lease.rs` (968), `control.rs` (751), `state.rs`, `main.rs` | Worker side: `handle_lease`, the heartbeat ticker, push-then-complete, shutdown and incarnation |

The protocol's safety lives in Postgres atomicity plus a few guards in Rust.
The TLA+ model (section 5) covers the files that `verification/models.json`
lists: the server and worker files above, without `worker_protocol.rs`, which
is in neither that list nor the action table in `verification/leases/README.md`.
Of `run_checkpoint.rs`, `WorkerLease.tla` uses only the recovery bound.

### 2.5 Computer access

| Where | What |
|---|---|
| `apps/server/src/domain/runtime_identity.rs` (139), `runtimes.rs`, `runtime_capabilities.rs`, `user_computer.rs` | Enrollment, device-key identity claims, capabilities, "the user's computer" |
| `apps/server/src/domain/investigate.rs` (1,630), `investigations.rs` (411) | Investigation targets, approvals, scope, watches, live-system grants |
| `apps/server/src/domain/virtual_desktop.rs` (312) | Desktop tool requests and viewer |
| `apps/worker/src/investigate.rs` (279), `workspace_exec.rs` (289), `desktop/` (tart on macOS, Linux VM, RFB; about 2,500) | Running commands and reads on the target, output capping and redaction, the VM desktop |

### 2.6 Boundaries and dependencies

```
                  crates/contracts (wire types, crypto, policy)  ◄── native app (macOS)
                     ▲            ▲             ▲
   ┌─────────────────┼────────────┼─────────────┼──────────────────────┐
   │ control plane (apps/server, Postgres)                             │
   │   Vault rules ──► Permissions ──► Leases/fence ──► Computer access│
   │        ▲              ▲  (approval hook)  │ (lease carries        │
   │        │              │                   │  sealed creds, files) │
   └────────┼──────────────┼───────────────────┼───────────────────────┘
            │ ws /api/worker (worker_protocol) │
   ┌────────┼──────────────┼───────────────────▼───────────────────────┐
   │ worker (apps/worker + kit + harness crates; macOS/Windows/Linux)  │
   │   identity/secret store ─► vault unseal ─► lease loop ─► harness  │
   │                                            └─► investigate/desktop│
   └───────────────────────────────────────────────────────────────────┘
```

Dependency order, leaf first: **Vault** (credentials and project files ride
on leases and grants) → **Permissions** (approval of tool calls and access;
stores grant credentials as vault ciphertext) → **Leases/fence** (a grant
assembles credentials; turns call the approval hook) → **Computer access**
(enrollment uses the device key; investigations need approvals and the worker
hub) → **Harness integrations** (run under a lease, with vault credentials
and the approval hook).

---

## 3. Phases

### How every phase switches over

The user asked that each phase switches over. The precedent is the move from
the TypeScript API to Rust: parity recordings (`apps/server/tests/parity_*.rs`,
`tests/fixtures/parity/`) and frozen conformance fixtures
(`crates/contracts/data/fixtures`). Each phase does the same:

1. **Freeze.** Record the current Rust behaviour as a fixture corpus: the
   phase's existing tests, plus generated inputs and the Rust answers to them.
2. **Build and prove.** Write the Rattle component with contracts. `bazel
   test` must give a verdict with **no axioms** (no foreign code).
3. **Shadow.** In tests and local runs only, the Rust server sends each input
   to both implementations and fails on any difference.
4. **Switch.** One pull request routes the server to the sidecar and
   **deletes the Rust implementation**. The fixture corpus and the existing
   tests keep running against the sidecar. A sidecar crash or timeout
   **fails closed**: refuse, never allow.

A phase only switches over when every consumer of the code it replaces can
reach the sidecar. Code the native app or a non-Linux worker also runs cannot
be deleted. The repository's no-duplication rule also forbids keeping a Rust
copy beside it. That rule is what decides which phases are possible today.

### Phase G: gate (prerequisite; no product code changes)

- Decide D1 to D3 (section 6).
- Build the pinned Rattle compiler once on an x86-64 Linux host (4 to 6 h,
  32 GiB) and publish it as an internal build image. Provision the proof job
  on a larger runner (at least 16 GB; the standard private `ubuntu-latest`
  runner has 8 GB) or a self-hosted x86-64 Linux machine (D5). Add a Bazel module for
  sidecars beside the Cargo workspace.
- Build a hello sidecar and the protocol shell in the server: spawn, frame,
  time out, restart, fail closed. Prove a trivial contract end to end in CI.
- **Exit:** a CI job produces a proved sidecar binary, and the server image
  for linux/amd64 runs it in the smoke test.

### Phase C1: permission decisions (pilot)

- **Moves:** `shell_restriction`, `shell_writes_files`, `target_restriction`,
  `credential_path`, `parse_shell`, the GitHub intercept decisions and
  `live_command_effect`, and the decision order of `request_tool_approval` as
  a pure function. Rust keeps the database reads, the approval rows and the
  HTTP layer.
- **Other consumers, rewired in C1.** Two server paths outside tool approval
  call these functions and stay in Rust after C1:
  - Permission routing. `approval_access` in
    `crates/contracts/src/workstream_permissions.rs` calls `shell_restriction`
    and `shell_writes_files`; `route_requirement` uses it to classify the
    approval hook as a read or a write, and
    `apps/server/src/domain/workstream_permissions.rs` calls
    `route_requirement`.
  - Investigation. `check_investigation` in `crates/contracts/src/investigate.rs`
    calls `target_restriction`, `parse_shell` and `live_command_effect`; its
    production caller is `apps/server/src/domain/investigate.rs`.

  Both are server-only, so C1 rewires them to sidecar calls in the
  switch-over pull request: the sidecar exposes each moved function as its
  own operation, and `approval_access` and `check_investigation` stay in Rust
  but ask the sidecar for those answers. The rest of `check_investigation`
  moves in C4. Keeping a Rust copy of the functions until the callers move
  is not an option, because the no-duplication rule forbids two
  implementations. A sidecar failure in either path fails closed (write
  access, refusal).
- **Why first:** pure, server-only, self-contained. It depends on contracts
  alone. A refusal is the safe failure. The value is clear: *proved* "a write
  to a repository outside the project is never allowed", "a restricted
  operation is always refused, with its rule". These are the "guards against
  mistakes" of `docs/agent-permissions.md`.
- **Equivalence:** the per-rule example commands in `restricted_operations.rs`
  tests, `docs/agent-permissions.md` completeness, the tool-approval and
  `workstream_permissions` server tests, `parity_agent_tools`, the
  `live_command_effect` table and investigation tests, and a generated corpus
  of shell commands.
- **Switch-over:** the Rust decision functions are deleted, and
  `approval_access` and `check_investigation` call the sidecar. The labels and
  constants the native app reads stay in `autopilot-contracts`.
- **Size:** medium. Shell parsing and the GitHub tables are the bulk.
- **Needs:** D1 (the server's core runs on x86-64 Linux only).

### Phase C2: Vault rules on the control plane

- **Moves:** path refusal (`local_path_refusal`, absolute or `..`), the
  per-file, per-count and per-repository limits, ciphertext shape checks
  (`stored_ciphertext`), the rotation plan, and which credentials and project
  files a lease may carry.
- **Stays in Rust:** the crypto itself, on both sides. The native app and
  workers encrypt and decrypt on macOS and Windows, which Rattle cannot
  target. The control plane's own crypto (broker minting in
  `credential_broker/mint.rs`, sealing in `credential_files.rs` and
  `project_mcps.rs`) already runs wherever `autopilot-server` runs, so under
  D1 (a) it could move to a sidecar on x86-64 Linux. That needs a proved
  XChaCha20-Poly1305 and X25519 in Rattle (D4), and it puts the vault key and
  token plaintext across the sidecar pipe. C2 leaves it in Rust; D4 decides
  whether a later phase ports it.
- **Equivalence:** the `harness_credentials` contract vectors (as fixtures),
  `credential_files` and vault server tests, `parity_projects`.
- **Switch-over:** the server-side rule functions are deleted.
- **Size:** small to medium.

### Phase C3: lease, run and fence decisions

- **Moves:** the decision core of the lease protocol, as functions from a row
  snapshot to an action. Fence accept or refuse, epoch on grant, expiry
  eligibility with the `held` guard, how `recover` treats each lease (finish a
  taken completion, requeue, park), and adoption matching (incarnation,
  `activeLeases`). Rust keeps the SQL and runs it as one statement or
  transaction per model step, as today.
- **What is proved:** each step's guard and effect match the TLA+ action it
  implements (section 5). **What stays trusted:** Postgres atomicity, and the
  SQL that applies the decided action. The model already states "each SQL
  statement is one step" as an assumption.
- **Equivalence:** `lease_recovery.rs`, `lease_regrant.rs`, `runtime_control`,
  `pm_mcp_lease`, `parity_run_hub_rest`, the TLA+ trace replays, and the
  mutation table.
- **Switch-over:** the Rust decision code in `lease_fence.rs`,
  `workstream_grant.rs` and `worker_hub.rs` is deleted. The worker side
  (`lease.rs`, `control.rs`) **cannot** move (it runs on macOS and Windows),
  so only the control-plane half switches over.
- **Size:** large. The decisions are interleaved with SQL today and must be
  separated first, and that separation is itself a Rust refactor ticket.

### Phase C4: computer access, control-plane half

- **Moves:** identity-claim rules (`claim_runtime_identity`: which device key
  may claim which runtime), investigation target, scope and approval rules
  (read versus write for live systems, restricted operations), and desktop
  tool authorization.
- **Equivalence:** `parity_investigations`, `investigation_workers`,
  `investigation_continuation`, `parity_verify_desktop`, `runtime_control`.
- **Size:** medium.

### Phase C5: worker side (harnesses, worker vault, worker computer access): **blocked**

Harness integrations, worker vault unsealing and redaction, the workspace
volume, the secret stores, `investigate`, `workspace_exec` and the desktop
all run on the user's macOS, Windows or Linux machines. They spawn
processes, which Rattle's std cannot do. They use OS keychains, `hdiutil`,
DPAPI and tart. Not one of them can switch over until Rattle targets
macOS/arm64 and Windows. Rattle lists that as an open question and is
unmaintained. The options are in D1.

### Order and what each phase removes

| Phase | Depends on | Removes from Rust at switch-over | Possible now? |
|---|---|---|---|
| G | — | nothing | yes, after D1–D3 |
| C1 Permissions | G | server-only tool-approval and restricted-operation decisions (permission routing and investigation call the sidecar) | yes, with D1 |
| C2 Vault rules | G | server-side vault path, limit and ciphertext rules | yes, with D1 |
| C3 Lease/fence | C2 (grant carries vault payloads), C1 (turns call approvals) | server-side lease decisions | yes, with D1 and a prior refactor |
| C4 Computer access (server) | C1, C3 | server-side identity, investigation and desktop rules | yes, with D1 |
| C5 Worker side | upstream targets | worker harness, vault, investigate, desktop | **no** |

C1 and C2 are independent of each other. C1 goes first because it is the best
pilot. The ticket's ordering (Vault first) is kept in the dependency chain:
C3 waits for C2.

---

## 4. Build, CI, release and worker-machine impact

**Build.**
- A second build system: Bazel (via Bazelisk) for Rattle beside Cargo and
  pnpm. Rattle has no Cargo integration and no package manager, so the
  sidecars live in a Bazel module in this repository.
- The compiler is built from source only. The pinned bootstrap needs x86-64
  Linux with AVX2, rustup with `x86_64-unknown-linux-musl`, gcc, 16 GiB to
  build programs, 32 GiB and 4 to 6 h to bootstrap. The first proved build of
  the standard library takes about 5 minutes on 12 cores. Incremental
  unproved builds are fast. Developers on the Mac Studio (arm64) cannot run
  the compiler natively. They need a remote x86-64 Linux builder, or a Linux
  VM with x86-64 emulation (not tried here).
- `rattle build --unproved` exists for iteration, but it carries no
  guarantees: "even safe code can corrupt memory". It must never ship.

**CI.**
- A new job on x86-64 Linux that runs `bazel test` (proofs and tests) against
  a prebuilt compiler image. This repository is private, and GitHub's
  standard `ubuntu-latest` runner for private repositories has 2 vCPU and
  8 GB (public repositories get 4 vCPU and 16 GB). That is under Rattle's
  16 GiB to build programs, so the existing `ubuntu-latest` jobs cannot build
  a proved sidecar even with a cached compiler. The proof job needs a larger
  runner: at least 16 GB to build programs, and 32 GB to bootstrap the
  compiler (or a self-hosted x86-64 Linux machine), with the bootstrap cached.
  The macOS job (`macos-latest` in `.github/workflows/native-dev.yml`) runs
  on Apple Silicon and cannot host the compiler either.
- Rattle's threat model: never share AnTT or Bazel caches with untrusted
  jobs. Pull requests from forks must not write the proof cache.

**Release.**
- `images.yml` builds the `api` image for `linux/amd64` and `linux/arm64`.
  After C1, the arm64 image has no core. Either drop arm64 (this breaks the
  Raspberry Pi deployment in `docs/deployment.md`) or keep a Rust copy there,
  which the switch-over rule and the no-duplication rule forbid.
- `pnpm dev` and the usual all-on-one-Mac setup run `autopilot-server` on
  macOS arm64. After C1 that server has no permission layer unless the
  sidecar runs in an x86-64 Linux VM or container on the Mac (D1).
- License: Rattle is Apache 2.0, and a sidecar links Rattle's std. Shipping
  it in images means carrying Rattle's `NOTICE`. Autopilot has no license
  chosen; the user should confirm that redistribution is acceptable.

**Worker machines.**
- Phases C1–C4 change nothing on workers: no new binaries, no new
  requirements. The worker protocol is unchanged.
- C5 would put x86-64 Linux binaries on worker machines that are macOS arm64
  and Windows x64. That is impossible today.

---

## 5. Verifying the port with the TLA+ lease model and the existing tests

The model (`verification/leases/WorkerLease.tla`, checked by TLC through
`verification/leases/check.sh`) and Rattle check different things, and they
fit together:

- **TLA+** checks the *protocol*. Over every interleaving of named atomic
  steps (Grant, ServerTakesMessage, FinishRun, Lapse/Expire, ServerRestart,
  Connect, Disconnect, worker steps), the six rules hold: `OneActiveLease`,
  `StaleWritesRejected`, `CompletedRunNotRerun`, `PlatformNeverEndsARun`,
  `NoWorkLost`, `HeldLeaseIsRunning`.
- **Rattle** checks each *step*. The C3 decision functions get contracts that
  state the model action's guard and effect. For example, the fence accepts
  only if lease, run, epoch and runtime match, the lease is active and it has
  not expired. A grant's epoch is greater than every earlier epoch for the
  run. `recover` never requeues a lease whose completion was taken. These are
  the per-step facts the TLA+ rules rest on.

Together they give a refinement argument: the code's step implements the
model's action (Rattle proof), and the model's actions keep the rules (TLC).
Postgres atomicity and the SQL that applies a decision stay assumptions, as
the model already states.

How the existing assets are reused at C3:

1. **The coverage table** in `verification/leases/README.md` is re-pointed
   from the Rust functions to the Rattle decision functions plus the
   remaining SQL. The `pin` in `verification/models.json` moves in the
   switch-over pull request, as the README asks.
2. **The mutation table** (M1–M4, `S_fence_ignores_epoch`, the `finding-*`
   variants) becomes a mutation test for the contracts. Each past bug, put
   back into the Rattle implementation, must make a proof fail. M3b ("not
   caught" by TLC) is a candidate for a per-step contract that catches it
   where the model does not.
3. **The traces** in `verification/leases/traces/*.txt` become committed
   replay tests against the server. The pilot's replays were scratch tests,
   never committed.
4. **The `fixed` check** must still pass on the post-switch coverage. Today
   it is hand-run and never a gate. Whether to make it required for the C3
   switch-over pull request is decision D6.
5. **Server tests** that exercise leases through HTTP and websockets
   (`lease_recovery`, `lease_regrant`, `runtime_control`, `pm_mcp_lease`,
   `parity_run_hub_rest`, `parity_run_commands`) run unchanged before and
   after. They are the behavioural-equivalence evidence the switch-over rule
   asks for.

Other phases have no TLA+ model. For them, the equivalence evidence is the
frozen corpora: the restricted-operation example commands and the
`agent-permissions.md` completeness test (C1), the `harness_credentials`
vectors (C2), and the investigation and desktop parity recordings (C4).

---

## 6. Risks and open decisions for the user

### Risks

| Risk | Effect |
|---|---|
| **Platform mismatch.** Rattle supports x86-64 Linux only, and Autopilot's core runs on macOS arm64, Windows and Linux arm64. | Worker-side phases cannot happen. Server-side phases force D1. |
| **Unmaintained research toolchain** with known soundness holes in AnTT and the front end, and stale-cache faults that once accepted false contracts | No upstream fixes. Autopilot would own a fork and its bootstrap. The proofs are only as good as the trusted base. |
| **FFI erodes the proof.** Foreign contracts are axioms, and a Rattle program called from foreign code cannot be proved. | Only the sidecar shape keeps a real verdict. An in-process port would verify glue. |
| **The safety lives in SQL.** Lease and approval invariants depend on Postgres statements and transactions. | Rattle proves the decisions, not the database. The trusted base keeps the SQL. |
| **Panics abort**, and stack or heap exhaustion is allowed by the theorem | The sidecar must be supervised, with fail-closed answers on a crash or timeout. |
| **A second build system and a large build host** (Bazel, 32 GiB x86-64 Linux, hours to bootstrap) | Slower onboarding. No local builds on the Mac Studio. |
| **No standard pieces** (serde, regex, crypto, async, process spawning) | Each phase writes its own protocol parsing in Rattle. Crypto (D4) is a project of its own. |
| **The compiler was not built in this investigation** (it needs x86-64 Linux with 32 GiB; this run was on an arm64 Mac) | Build times and limits above come from Rattle's documentation, not a measurement. Phase G measures them. |

### Decisions

- **D1. Where does the Rattle core run?** Choose one:
  (a) The control plane's core runs only on x86-64 Linux. Drop the arm64
  server image. Local Mac setups run the sidecar in an x86-64 Linux VM or
  container, or connect to a Linux control plane.
  (b) Wait for upstream macOS and arm64 targets, and do no switch-over until
  then.
  (c) Stop here.
  Without (a), no phase can switch over today without breaking a platform.
- **D2. Interop shape.** Use a sidecar process with no foreign code (keeps a
  full proof; recommended), or in-process linking with Rust as axioms (no
  real proof, and Rattle must own `main`).
- **D3. Own the toolchain.** Accept pinning, forking and bootstrapping an
  unmaintained compiler for production, and who maintains it.
- **D4. Crypto.** Keep RustCrypto for all vault crypto, or write and prove
  XChaCha20-Poly1305 and X25519 in Rattle. The control plane already does
  crypto with the vault key and plaintext (broker minting, sealing credential
  files and MCP secrets to a runtime), and that code runs wherever
  `autopilot-server` runs, so under D1 (a) a Rattle crypto port could replace
  it on an x86-64 Linux control plane without waiting for client targets.
  The client crypto (native app, workers) still could not move. The port is
  large, and it routes the vault key through the sidecar protocol.
- **D5. Build host.** Decide where the compiler is bootstrapped and where CI
  proofs run. The standard private `ubuntu-latest` runner (2 vCPU, 8 GB) is
  too small for either. Options: a larger GitHub-hosted Linux runner (at
  least 16 GB to build programs, 32 GB to bootstrap) or a new self-hosted
  x86-64 Linux machine. The Mac Studio and the `macos-latest` runner cannot
  run the compiler.
- **D6. TLA+ as a gate.** Should the lease model's `fixed` check and mutation
  table be required for the C3 switch-over (they are hand-run and advisory
  today)?
- **D7. Alternatives.** Verification tools for Rust itself (for example Verus,
  Kani or Creusot) keep every current platform and need no second language or
  build system. They do not meet the ticket's goal of moving to Rattle, so
  they are named only so the choice is informed.

### Recommendation

Approve **phase G and phase C1 only**, and only if D1 (a) is acceptable. C1
is small, server-only and safe to fail. It answers in practice what this
investigation could only read: build time, proof effort per rule, and
sidecar operation. Ticket C2–C4 after C1 has switched over. Leave C5 until
Rattle supports the platforms the worker runs on. If D1 (a) is not
acceptable, the migration should wait for upstream targets.
