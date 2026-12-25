#!/bin/sh
# Install the pinned tla2tools.jar into $AUTOPILOT_TOOLCHAIN_HOME/tla (or the
# directory given), and check its digest. Java 11+ is not installed here.
#
#   verification/install-tools.sh            $AUTOPILOT_TOOLCHAIN_HOME/tla/tla2tools.jar
#   verification/install-tools.sh <dir>      <dir>/tla2tools.jar
#
# Bumping TLA+: change the version and the digest together (MAINTENANCE.md).
set -eu
TLA_VERSION=1.8.0-20261216.023401-146
TLA_SHA256=dc85d9ae0ddc5c5f96e11229c95415e606198b0565e23cc9faa4e9039a35713b
# Upstream replaces the jar on its GitHub release with every build; these stay for 90 days.
TLA_BUILDS=https://central.sonatype.com/repository/maven-snapshots/org/lamport/tla2tools/1.8.0-SNAPSHOT

dir=${1:-${AUTOPILOT_TOOLCHAIN_HOME:?set AUTOPILOT_TOOLCHAIN_HOME or name a directory}/tla}
jar="$dir/tla2tools.jar"

sha256() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

if [ -f "$jar" ] && [ "$(sha256 "$jar")" = "$TLA_SHA256" ]; then
  echo "tla2tools.jar $TLA_VERSION already at $jar"
  exit 0
fi
mkdir -p "$dir"
curl -fsSL --retry 3 -o "$jar.part" "$TLA_BUILDS/tla2tools-$TLA_VERSION.jar"
got=$(sha256 "$jar.part")
if [ "$got" != "$TLA_SHA256" ]; then
  rm -f "$jar.part"
  echo "tla2tools.jar $TLA_VERSION has sha256 $got, expected $TLA_SHA256" >&2
  exit 1
fi
mv "$jar.part" "$jar"
echo "installed tla2tools.jar $TLA_VERSION at $jar"
