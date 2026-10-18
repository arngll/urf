#!/bin/sh
exec "$(dirname "$0")/tla.sh" --traces "$@"
