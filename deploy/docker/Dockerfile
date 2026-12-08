# syntax=docker/dockerfile:1.7
# Build from the repository root:
#   docker buildx build -f deploy/docker/Dockerfile --target api    --platform linux/arm64 -t autopilot-api .
#   docker buildx build -f deploy/docker/Dockerfile --target worker --platform linux/arm64 -t autopilot-worker .

ARG NODE_VERSION=22

# Debian 13: the PGlite engine autopilot-server embeds needs glibc 2.38 or later.
FROM node:${NODE_VERSION}-trixie-slim AS base
ENV PNPM_HOME=/pnpm \
    PATH=/pnpm:$PATH \
    CI=1 \
    COREPACK_ENABLE_DOWNLOAD_PROMPT=0
RUN corepack enable
WORKDIR /app

# Every package and plugin manifest, gathered rather than listed, so a new
# plugin cannot ship without its dependencies. A pattern with no match (no
# built-in plugin is a JavaScript package any more) is skipped.
FROM base AS manifests
COPY packages packages
COPY plugins plugins
RUN mkdir -p /manifests && for f in packages/*/package.json plugins/*/package.json; do \
      [ -f "$f" ] || continue; \
      mkdir -p "/manifests/$(dirname "$f")" && cp "$f" "/manifests/$f"; \
    done

FROM base AS deps
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps/plugin-host/package.json apps/plugin-host/
COPY --from=manifests /manifests ./
RUN --mount=type=cache,id=autopilot-pnpm,target=/pnpm/store \
    pnpm config set store-dir /pnpm/store && pnpm install --frozen-lockfile
COPY tsconfig.base.json ./
COPY packages packages
COPY plugins plugins
COPY packages/contracts/src packages/contracts/src
COPY apps/plugin-host apps/plugin-host
COPY skills skills

# The Rust binaries: the worker (apps/worker) and the control plane's server
# (apps/server), built together so both images share one compile. The images
# have no native app, so the workspace is narrowed to the crates these build
# from.
#
# They are compiled on the build machine's own processor for the image's
# processor: rustc under emulation takes most of an hour for arm64. The
# server links the PGlite engine, a prebuilt static library per target, and
# zlib, so a cross build also installs the target's zlib.
FROM --platform=$BUILDPLATFORM rust:1-trixie AS rust-build
ARG TARGETARCH
WORKDIR /src
RUN case "$TARGETARCH" in \
      arm64) triple=aarch64-unknown-linux-gnu; gcc=aarch64-linux-gnu; libc=arm64 ;; \
      amd64) triple=x86_64-unknown-linux-gnu; gcc=x86_64-linux-gnu; libc=amd64 ;; \
      *) echo "no Rust target for $TARGETARCH" >&2; exit 1 ;; \
    esac \
 && printf 'triple=%s\ngcc=%s\n' "$triple" "$gcc" > /rust-target.env \
 && rustup target add "$triple" \
 && if [ "$(rustc -vV | sed -n 's/^host: //p')" != "$triple" ]; then \
      dpkg --add-architecture "$libc" \
   && apt-get update \
   && apt-get install -y --no-install-recommends "gcc-$(echo "$gcc" | tr _ -)" "libc6-dev-$libc-cross" "zlib1g-dev:$libc" \
   && rm -rf /var/lib/apt/lists/*; \
    fi
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY apps/worker apps/worker
COPY apps/server apps/server
COPY apps/plugin-runner apps/plugin-runner
COPY plugins plugins
COPY packages/contracts/src packages/contracts/src
RUN sed -i -e '/"apps\/native\//d' Cargo.toml
# One registry per architecture: both builds unpacking crates into a shared one
# collide ("failed to unpack package … File exists").
#
# pglite-rs-sys downloads the PGlite engine into $HOME/.cache/pglite-rs and
# cargo does not rerun its build script once target/ is cached, so HOME lives
# inside the target cache: the engine and the build that points at it are kept
# or dropped together.
RUN --mount=type=cache,id=autopilot-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry \
    --mount=type=cache,id=autopilot-cargo-target-v2-${TARGETARCH},target=/src/target \
    . /rust-target.env \
 && export HOME=/src/target/home \
 && if command -v "$gcc-gcc" >/dev/null; then \
      env=$(echo "$triple" | tr 'a-z-' 'A-Z_') \
   && export "CARGO_TARGET_${env}_LINKER=$gcc-gcc" "CC_$(echo "$triple" | tr - _)=$gcc-gcc"; \
    fi \
 && cargo build --release -p autopilot-worker -p autopilot-server -p autopilot-plugin-runner --target "$triple" \
 && cp "target/$triple/release/autopilot-worker" "target/$triple/release/autopilot-server" "target/$triple/release/autopilot-plugin-runner" /usr/local/bin/

# OS packages and the entrypoint: independent of the source, so a code change
# never rebuilds them.
FROM base AS os
RUN apt-get update \
 && apt-get install -y --no-install-recommends git openssh-client ca-certificates tini curl procps \
 && rm -rf /var/lib/apt/lists/*
COPY deploy/docker/entrypoint.sh /usr/local/bin/autopilot-entrypoint
RUN chmod 0755 /usr/local/bin/autopilot-entrypoint \
 && mkdir -p /data \
 && chown node:node /data
ENV NODE_ENV=production \
    DATA_DIR=/data \
    GIT_TERMINAL_PROMPT=0
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/autopilot-entrypoint"]

# The worker's toolchain and harness CLIs, also independent of the source:
# they used to sit after the app copy and were reinstalled on every commit.
FROM os AS worker-tools
# Agents run project builds and tests, so the worker carries a general toolchain.
RUN apt-get update \
 && apt-get install -y --no-install-recommends python3 make g++ ripgrep jq procps less unzip \
 && rm -rf /var/lib/apt/lists/*
ARG CLAUDE_CODE_VERSION=latest
ARG CODEX_VERSION=latest
ARG OPENCODE_VERSION=latest
# CI passes the date, so "latest" is re-resolved once a day rather than frozen
# in the layer cache (or reinstalled on every commit, as before).
ARG HARNESS_CLI_REFRESH=unset
RUN echo "harness CLIs as of ${HARNESS_CLI_REFRESH}" \
 && npm install -g --no-fund --no-audit \
      "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION}" \
      "@openai/codex@${CODEX_VERSION}" \
      "opencode-ai@${OPENCODE_VERSION}" \
 && npm cache clean --force \
 && claude --version && codex --version && opencode --version
# Mount points for harness logins, so a named volume inherits node ownership.
RUN mkdir -p /home/node/.claude /home/node/.codex /home/node/.config/opencode /home/node/.local/share/opencode \
 && chown -R node:node /home/node

# autopilot-server owns the port and the database, answers the routes ported
# to Rust and starts the TypeScript API from /app behind it for the rest
# (docs/server.md).
FROM os AS api
COPY --from=deps --chown=root:root /app /app
COPY --from=rust-build /usr/local/bin/autopilot-server /usr/local/bin/autopilot-server
# Installed WebAssembly plugins run in it; the server finds it beside itself.
COPY --from=rust-build /usr/local/bin/autopilot-plugin-runner /usr/local/bin/autopilot-plugin-runner
ARG AUTOPILOT_COMMIT=unknown
ENV AUTOPILOT_COMMIT=${AUTOPILOT_COMMIT} \
    AUTOPILOT_HOST=0.0.0.0 \
    AUTOPILOT_REPO_ROOT=/app \
    PORT=3001
USER node
EXPOSE 3001
HEALTHCHECK --interval=30s --timeout=5s --start-period=120s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${PORT}/api/health" >/dev/null || exit 1
CMD ["/usr/local/bin/autopilot-server"]

FROM worker-tools AS worker
COPY --from=rust-build /usr/local/bin/autopilot-worker /usr/local/bin/autopilot-worker
ARG AUTOPILOT_COMMIT=unknown
ENV AUTOPILOT_COMMIT=${AUTOPILOT_COMMIT}
USER node
WORKDIR /home/node
CMD ["/usr/local/bin/autopilot-worker"]
