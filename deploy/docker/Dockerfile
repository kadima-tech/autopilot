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
# Electron is a devDependency of the desktop shell only; its binary is never used in a container.
ENV ELECTRON_SKIP_BINARY_DOWNLOAD=1
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps/api/package.json apps/api/
COPY apps/desktop/package.json apps/desktop/
COPY apps/web/package.json apps/web/
COPY packages/contracts/package.json packages/contracts/
COPY workers/runtime-agent/package.json workers/runtime-agent/
RUN --mount=type=cache,id=autopilot-pnpm,target=/pnpm/store \
    pnpm config set store-dir /pnpm/store && pnpm install --frozen-lockfile
COPY tsconfig.base.json ./
COPY packages packages
COPY apps/api apps/api
COPY workers workers
COPY skills skills

FROM deps AS web-build
COPY apps/web apps/web
RUN pnpm --filter @autopilot/web build

FROM base AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends git openssh-client ca-certificates tini curl \
 && rm -rf /var/lib/apt/lists/*
COPY deploy/docker/entrypoint.sh /usr/local/bin/autopilot-entrypoint
RUN chmod 0755 /usr/local/bin/autopilot-entrypoint \
 && mkdir -p /data \
 && chown node:node /data
COPY --from=deps --chown=root:root /app /app
ARG AUTOPILOT_COMMIT=unknown
ENV NODE_ENV=production \
    DATA_DIR=/data \
    AUTOPILOT_COMMIT=${AUTOPILOT_COMMIT} \
    GIT_TERMINAL_PROMPT=0
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/autopilot-entrypoint"]

FROM runtime AS api
COPY --from=web-build /app/apps/web/dist /app/apps/web/dist
ENV AUTOPILOT_HOST=0.0.0.0 \
    PORT=3001 \
    AUTOPILOT_WEB_DIR=/app/apps/web/dist
USER node
EXPOSE 3001
HEALTHCHECK --interval=30s --timeout=5s --start-period=120s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${PORT}/api/health" >/dev/null || exit 1
CMD ["/app/node_modules/.bin/tsx", "apps/api/src/server.ts"]

FROM runtime AS worker
# Agents run project builds and tests, so the worker carries a general toolchain.
RUN apt-get update \
 && apt-get install -y --no-install-recommends python3 make g++ ripgrep jq procps less unzip \
 && rm -rf /var/lib/apt/lists/*
ARG CLAUDE_CODE_VERSION=latest
ARG CODEX_VERSION=latest
ARG OPENCODE_VERSION=latest
RUN npm install -g --no-fund --no-audit \
      "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION}" \
      "@openai/codex@${CODEX_VERSION}" \
      "opencode-ai@${OPENCODE_VERSION}" \
 && npm cache clean --force \
 && claude --version && codex --version && opencode --version
# Mount points for harness logins, so a named volume inherits node ownership.
RUN mkdir -p /home/node/.claude /home/node/.codex /home/node/.config/opencode /home/node/.local/share/opencode \
 && chown -R node:node /home/node
USER node
CMD ["/app/node_modules/.bin/tsx", "workers/runtime-agent/src/index.ts"]
