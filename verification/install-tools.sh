#!/bin/sh
# Install the pinned tla2tools.jar, and the libraries it loads in lib/ next to
# it, into $AUTOPILOT_TOOLCHAIN_HOME/tla (or the directory given), and check
# their digests. Java 11+ is not installed here.
#
#   verification/install-tools.sh            $AUTOPILOT_TOOLCHAIN_HOME/tla/tla2tools.jar
#   verification/install-tools.sh <dir>      <dir>/tla2tools.jar
#
# Bumping TLA+: change the build and its digest together (MAINTENANCE.md).
set -eu
TLA_BUILD=1.8.0-20261216.023401-146
TLA_SHA256=dc85d9ae0ddc5c5f96e11229c95415e606198b0565e23cc9faa4e9039a35713b
# Upstream replaces the jar on its GitHub release with every build; these stay for 90 days.
TLA_BUILDS=https://central.sonatype.com/repository/maven-snapshots/org/lamport/tla2tools/1.8.0-SNAPSHOT
CENTRAL=https://repo1.maven.org/maven2

dir=${1:-${AUTOPILOT_TOOLCHAIN_HOME:?set AUTOPILOT_TOOLCHAIN_HOME or name a directory}/tla}

sha256() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

# install <file> <sha256> <url>
install() {
  jar="$dir/$1"
  if [ -f "$jar" ] && [ "$(sha256 "$jar")" = "$2" ]; then
    echo "${3##*/} already at $jar"
    return 0
  fi
  curl -fsSL --retry 3 -o "$jar.part" "$3"
  got=$(sha256 "$jar.part")
  if [ "$got" != "$2" ]; then
    rm -f "$jar.part"
    echo "$3 has sha256 $got, expected $2" >&2
    exit 1
  fi
  mv "$jar.part" "$jar"
  echo "installed ${3##*/} at $jar"
}

mkdir -p "$dir/lib"
install lib/mailapi.jar 7e48062979926440efc304514035bff83199d9fbb34470fbc6355f0827755914 "$CENTRAL/com/sun/mail/mailapi/1.6.8/mailapi-1.6.8.jar"
install lib/gson.jar 2cbd119bf1961c28788310963dc80ba65f58cdeec1dd139c8bdb1240faa2c36f "$CENTRAL/com/google/code/gson/gson/2.14.0/gson-2.14.0.jar"
install lib/prettier4j.jar c798de2c5c19cb03ceb27b264c6a7e74bbd94e243f9a08b0f05906980369882f "$CENTRAL/com/opencastsoftware/prettier4j/0.3.2/prettier4j-0.3.2.jar"
install tla2tools.jar "$TLA_SHA256" "$TLA_BUILDS/tla2tools-$TLA_BUILD.jar"
