#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
if [ "${1-}" != --run-ignored ]; then
    printf '%s\n' '{"ignored":1,"reason":"usrv-6so.189.1: metrics comparator not implemented","blocked":false}'
    exit 0
fi
jq -n -L tools -f tools/metrics-tests.jq
