#!/usr/bin/env bash
# Smoke-test built images: auth refusal, health, auth enforcement, worker
# enrollment, one scripted run end to end, and which routes the Rust server
# answers itself and which it forwards to the TypeScript API.
#
#   deploy/docker/smoke-test.sh <api-image> <worker-image>
set -euo pipefail

API_IMAGE=${1:?api image}
WORKER_IMAGE=${2:?worker image}
TOKEN=smoke-token-$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
RUN=ap-smoke-$$
NET=$RUN-net
VOL=$RUN-data

cleanup() {
  docker rm -f "$RUN-api" "$RUN-worker" >/dev/null 2>&1 || true
  docker volume rm "$VOL" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
}
trap cleanup EXIT

fail() {
  echo "FAIL: $*" >&2
  docker logs "$RUN-api" 2>&1 | tail -40 >&2 || true
  docker logs "$RUN-worker" 2>&1 | tail -40 >&2 || true
  exit 1
}

api() { docker exec "$RUN-api" curl -s -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' "$@"; }
status() { docker exec "$RUN-api" curl -s -o /dev/null -w '%{http_code}' "$@"; }
# Which side of the control plane answered: the Rust server or the TypeScript API behind it.
served_by() {
  docker exec "$RUN-api" curl -s -o /dev/null -D - "$@" | tr -d '\r' \
    | awk -F': ' 'tolower($1) == "x-autopilot-served-by" { print $2 }'
}

echo "== the API refuses a network bind without a token"
if docker run --rm "$API_IMAGE" >/tmp/$RUN-notoken.log 2>&1; then fail "API started without a token"; fi
grep -q "without authentication" /tmp/$RUN-notoken.log || fail "unexpected refusal message: $(tail -3 /tmp/$RUN-notoken.log)"

docker network create "$NET" >/dev/null
docker volume create "$VOL" >/dev/null
docker run -d --name "$RUN-api" --network "$NET" -v "$VOL:/data" \
  -e AUTOPILOT_API_TOKEN="$TOKEN" -e AUTOPILOT_ALLOW_NEW_DB=1 "$API_IMAGE" >/dev/null

echo "== the API becomes healthy"
for _ in $(seq 1 60); do
  [ "$(status http://127.0.0.1:3001/api/health)" = 200 ] && break
  sleep 3
done
[ "$(status http://127.0.0.1:3001/api/health)" = 200 ] || fail "health never returned 200"

echo "== the Rust server answers in front, with the TypeScript API behind it"
# Not piped: under pipefail, grep -q closing the pipe early fails the writer.
logs=$(docker logs "$RUN-api" 2>&1)
grep -q "\[server\] listening" <<<"$logs" || fail "the Rust server did not start"
grep -q "\[api\] listening" <<<"$logs" || fail "the TypeScript API behind it did not start"
[ "$(served_by http://127.0.0.1:3001/api/health)" = rust ] || fail "/api/health was not answered by the Rust server"
[ "$(served_by -H "Authorization: Bearer $TOKEN" http://127.0.0.1:3001/api/providers)" = typescript ] \
  || fail "/api/providers was not forwarded to the TypeScript API"

echo "== every built-in plugin's module loads"
if docker logs "$RUN-api" 2>&1 | grep -E "routes not served|failed to start"; then fail "a built-in plugin did not load"; fi

echo "== auth is enforced"
[ "$(status http://127.0.0.1:3001/api/snapshot)" = 401 ] || fail "unauthenticated snapshot was not 401"
[ "$(status -H "Authorization: Bearer $TOKEN" http://127.0.0.1:3001/api/snapshot)" = 200 ] || fail "authenticated snapshot was not 200"

echo "== the worker enrolls and shares the data directory"
docker run -d --name "$RUN-worker" --network "$NET" -v "$VOL:/data" \
  -e CONTROL_URL="ws://$RUN-api:3001/api/worker" -e RUNTIME_ID=rt_smoke -e RUNTIME_NAME=smoke \
  -e RUNTIME_TOKEN="$TOKEN" "$WORKER_IMAGE" >/dev/null
for _ in $(seq 1 40); do
  docker logs "$RUN-api" 2>&1 | grep -q "runtime rt_smoke shares this data directory" && break
  sleep 3
done
docker logs "$RUN-api" 2>&1 | grep -q "runtime rt_smoke shares this data directory" || fail "worker never enrolled"
# A new runtime key gets no leases until the operator approves it (in the
# native app's Settings; here through the same endpoint).
api -X POST http://127.0.0.1:3001/api/runtimes/rt_smoke/approve -d '{}' | grep -q '"ok":true' \
  || fail "approving the runtime was rejected"
for bin in claude codex opencode; do
  docker exec "$RUN-worker" sh -c "command -v $bin" >/dev/null || fail "$bin is missing from the worker image"
done

echo "== a scripted run completes"
api -X POST http://127.0.0.1:3001/api/commands \
  -d '{"type":"task.create","idempotencyKey":"smoke","payload":{"projectId":"proj_notes","title":"Smoke test","objective":"Exercise the pipeline","adapter":"scripted"}}' \
  | grep -q '"ok":true' || fail "task.create was rejected"
state=none
for _ in $(seq 1 60); do
  state=$(api http://127.0.0.1:3001/api/workstreams | node -e '
    const j = JSON.parse(require("fs").readFileSync(0, "utf8"));
    const w = (j.workstreams ?? j).find((w) => w.title === "Smoke test");
    process.stdout.write(w ? String(w.status) : "");')
  case "$state" in ready_to_merge) break ;; failed|stalled) fail "run ended as $state" ;; esac
  sleep 3
done
[ "$state" = ready_to_merge ] || fail "run did not reach ready_to_merge (last: ${state:-none})"

echo "== the Rust server answers its own routes"
# Only autopilot-server serves the stages route; the TypeScript API has no twin.
ws=$(api http://127.0.0.1:3001/api/workstreams | node -e '
  const j = JSON.parse(require("fs").readFileSync(0, "utf8"));
  process.stdout.write((j.workstreams ?? j).find((w) => w.title === "Smoke test")?.id ?? "");')
[ -n "$ws" ] || fail "the smoke workstream has no id"
[ "$(status -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:3001/api/workstreams/$ws/stages")" = 200 ] \
  || fail "GET /api/workstreams/:id/stages was not 200: the image is not running autopilot-server"

echo "OK: images passed the smoke test"
