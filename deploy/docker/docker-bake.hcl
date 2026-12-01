# Both images in one BuildKit invocation, so they build in parallel and the
# `rust-build` stage they share compiles once. CI's smoke job uses the
# `smoke` group; by hand: docker buildx bake -f deploy/docker/docker-bake.hcl smoke
variable "AUTOPILOT_COMMIT" { default = "unknown" }
variable "HARNESS_CLI_REFRESH" { default = "unset" }

group "smoke" {
  targets = ["api", "worker"]
}

target "_common" {
  context    = "."
  dockerfile = "deploy/docker/Dockerfile"
  platforms  = ["linux/amd64"]
  args = {
    AUTOPILOT_COMMIT    = AUTOPILOT_COMMIT
    HARNESS_CLI_REFRESH = HARNESS_CLI_REFRESH
  }
}

target "api" {
  inherits = ["_common"]
  target   = "api"
  tags     = ["autopilot-api:smoke"]
}

target "worker" {
  inherits = ["_common"]
  target   = "worker"
  tags     = ["autopilot-worker:smoke"]
}
