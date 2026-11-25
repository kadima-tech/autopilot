#!/usr/bin/env bash
# Regenerate the structure and hotspot graphs from the git checkout.
# One command, from anywhere: tools/codebase-graphs/generate.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"
if [[ ! -x .venv/bin/python ]]; then
  python3 -m venv .venv
  .venv/bin/pip install --disable-pip-version-check -r requirements.txt
fi
exec .venv/bin/python generate.py "$@"
