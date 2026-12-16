#!/bin/sh
# Check the design-to-engineering handoff model with TLC. Never run by CI. The checks are
# in ./checks; verification/tlc-check.sh runs them and says how to read a line.
here=$(cd "$(dirname "$0")" && pwd)
exec "$here/../tlc-check.sh" "$here" "$@"
