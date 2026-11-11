#!/bin/sh
set -eu

# Swarm secrets arrive as files; expose FOO_FILE as FOO for tools that only read env.
for name in GITHUB_TOKEN GITLAB_TOKEN CLAUDE_CODE_OAUTH_TOKEN ANTHROPIC_API_KEY OPENAI_API_KEY DEEPSEEK_API_KEY; do
  eval "file=\${${name}_FILE:-}"
  if [ -n "$file" ] && [ -r "$file" ]; then
    export "$name=$(cat "$file")"
  fi
done

git config --global user.name "${AUTOPILOT_GIT_NAME:-Autopilot}"
git config --global user.email "${AUTOPILOT_GIT_EMAIL:-autopilot@localhost}"
git config --global init.defaultBranch main

# The helper reads the token from the environment at call time, so it is never written to disk.
if [ -n "${GITHUB_TOKEN:-}" ]; then
  git config --global credential.https://github.com.helper \
    '!f() { test "$1" = get && echo username=x-access-token && echo "password=$GITHUB_TOKEN"; }; f'
fi
if [ -n "${GITLAB_TOKEN:-}" ]; then
  git config --global credential.https://gitlab.com.helper \
    '!f() { test "$1" = get && echo username=oauth2 && echo "password=$GITLAB_TOKEN"; }; f'
fi

exec "$@"
