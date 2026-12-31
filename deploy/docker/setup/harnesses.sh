#!/bin/sh
# The harness CLIs, and the folders of their logins, so that a volume mounted there belongs to node.
set -e
npm install -g --no-fund --no-audit \
  "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION:-latest}" \
  "@openai/codex@${CODEX_VERSION:-latest}" \
  "opencode-ai@${OPENCODE_VERSION:-latest}"
npm cache clean --force
claude --version && codex --version && opencode --version
mkdir -p /home/node/.claude /home/node/.codex /home/node/.config/opencode /home/node/.local/share/opencode
chown -R node:node /home/node
