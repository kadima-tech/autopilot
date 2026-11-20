# syntax=docker/dockerfile:1.7
# Build from the repository root:
#   docker buildx build -f deploy/docker/Dockerfile --target api    --platform linux/arm64 -t autopilot-api .
#   docker buildx build -f deploy/docker/Dockerfile --target worker --platform linux/arm64 -t autopilot-worker .

ARG NODE_VERSION=22

FROM node:${NODE_VERSION}-bookworm-slim AS base
ENV PNPM_HOME=/pnpm \
    PATH=/pnpm:$PATH \
    CI=1 \
    COREPACK_ENABLE_DOWNLOAD_PROMPT=0
RUN corepack enable
WORKDIR /app

FROM base AS deps
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps/api/package.json apps/api/
COPY packages/contracts/package.json packages/contracts/
COPY packages/plugin-api/package.json packages/plugin-api/
COPY plugins/linear/package.json plugins/linear/
COPY plugins/github/package.json plugins/github/
COPY plugins/gitlab/package.json plugins/gitlab/
COPY plugins/harness-antigravity/package.json plugins/harness-antigravity/
COPY plugins/harness-claude/package.json plugins/harness-claude/
COPY plugins/harness-codex/package.json plugins/harness-codex/
COPY plugins/harness-detect/package.json plugins/harness-detect/
COPY plugins/harness-dsh/package.json plugins/harness-dsh/
COPY plugins/harness-grok/package.json plugins/harness-grok/
COPY plugins/harness-opencode/package.json plugins/harness-opencode/
RUN --mount=type=cache,id=autopilot-pnpm,target=/pnpm/store \
    pnpm config set store-dir /pnpm/store && pnpm install --frozen-lockfile
COPY tsconfig.base.json ./
COPY packages packages
COPY plugins plugins
COPY packages/contracts/src packages/contracts/src
COPY apps/api apps/api
COPY skills skills

# The Rust worker (apps/worker). The image has no native app, so the
# workspace is narrowed to the crates the worker builds from.
#
# It is compiled on the build machine's own processor for the image's
# processor: rustc under emulation takes most of an hour for arm64.
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS worker-build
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
      apt-get update \
   && apt-get install -y --no-install-recommends "gcc-$(echo "$gcc" | tr _ -)" "libc6-dev-$libc-cross" \
   && rm -rf /var/lib/apt/lists/*; \
    fi
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY apps/worker apps/worker
COPY plugins plugins
COPY packages/contracts/src packages/contracts/src
RUN sed -i -e '/"apps\/native\//d' -e '/"apps\/server"/d' Cargo.toml
# One registry per architecture: both builds unpacking crates into a shared one
# collide ("failed to unpack package … File exists").
RUN --mount=type=cache,id=autopilot-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry \
    --mount=type=cache,id=autopilot-cargo-target-${TARGETARCH},target=/src/target \
    . /rust-target.env \
 && if command -v "$gcc-gcc" >/dev/null; then \
      env=$(echo "$triple" | tr 'a-z-' 'A-Z_') \
   && export "CARGO_TARGET_${env}_LINKER=$gcc-gcc" "CC_$(echo "$triple" | tr - _)=$gcc-gcc"; \
    fi \
 && cargo build --release -p autopilot-worker --target "$triple" \
 && cp "target/$triple/release/autopilot-worker" /usr/local/bin/autopilot-worker

# OS packages and the entrypoint: independent of the source, so a code change
# never rebuilds them.
FROM base AS os
RUN apt-get update \
 && apt-get install -y --no-install-recommends git openssh-client ca-certificates tini curl \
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

FROM os AS api
COPY --from=deps --chown=root:root /app /app
ARG AUTOPILOT_COMMIT=unknown
ENV AUTOPILOT_COMMIT=${AUTOPILOT_COMMIT} \
    AUTOPILOT_HOST=0.0.0.0 \
    PORT=3001
USER node
EXPOSE 3001
HEALTHCHECK --interval=30s --timeout=5s --start-period=120s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${PORT}/api/health" >/dev/null || exit 1
CMD ["/app/node_modules/.bin/tsx", "apps/api/src/server.ts"]

FROM worker-tools AS worker
COPY --from=worker-build /usr/local/bin/autopilot-worker /usr/local/bin/autopilot-worker
ARG AUTOPILOT_COMMIT=unknown
ENV AUTOPILOT_COMMIT=${AUTOPILOT_COMMIT}
USER node
WORKDIR /home/node
CMD ["/usr/local/bin/autopilot-worker"]
