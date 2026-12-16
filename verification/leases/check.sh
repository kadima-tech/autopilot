#!/bin/sh
# Check the worker lease model with TLC. Never run by CI. The checks are in
# ./checks; verification/tlc-check.sh runs them and says how to read a line.
#
#   verification/leases/check.sh                     every check
#   verification/leases/check.sh fixed M2_adopt_any  only the ones named
here=$(cd "$(dirname "$0")" && pwd)
exec "$here/../tlc-check.sh" "$here" "$@"
