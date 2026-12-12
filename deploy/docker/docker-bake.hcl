# Both images in one BuildKit invocation, so they build in parallel and share
# the `binaries` stage. CI sets BINARIES to the directory holding the binaries
# it built; by hand, compiling from source:
#   docker buildx bake -f deploy/docker/docker-bake.hcl smoke
variable "AUTOPILOT_COMMIT" { default = "unknown" }
variable "HARNESS_CLI_REFRESH" { default = "unset" }
variable "PLATFORM" { default = "linux/amd64" }
variable "BINARIES" { default = "" }

group "smoke" {
  targets = ["api", "worker"]
}

# Filled by docker/metadata-action's bake file in CI (the OCI labels).
target "docker-metadata-action" {}

target "_common" {
  inherits   = ["docker-metadata-action"]
  context    = "."
  dockerfile = "deploy/docker/Dockerfile"
  platforms  = [PLATFORM]
  contexts   = BINARIES != "" ? { binaries = BINARIES } : {}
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
