# Maintenance

## Maintenance Log

### 2026-11-11 — container images, Swarm stack and authentication for a cluster install

- Added `deploy/docker/Dockerfile` (targets `api` and `worker`, linux/arm64) and
  `deploy/portainer/autopilot-stack.yml` + `autopilot.env.example` to run the control
  plane and one worker on the home Swarm. Nothing was deployed or pushed; steps are in
  `docs/deployment.md`.
- The stack uses the shared Postgres (`DATABASE_URL`) rather than PGlite: the PGlite
  data-dir lock is pid-based and every container is pid 1.
- The API now refuses a non-loopback bind without `AUTOPILOT_API_TOKEN`, and runtimes
  enroll with `AUTOPILOT_WORKER_TOKEN`. Runtimes that cannot read the API's
  `DATA_DIR/install-id` get no leases.
- The harness CLIs in the worker image float on `latest` unless pinned with build
  args; rebuild the worker image to pick up harness releases.
- Image builds could not be run on the development Mac: Docker Desktop's VM store
  returned I/O errors and the Podman machine refused SSH. Build on a healthy daemon.

## Recurring Patterns

None yet. Candidates to watch: harness CLI upgrades in the worker image, and token
rotation.
