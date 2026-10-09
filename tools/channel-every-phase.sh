#!/bin/sh
exec "$(dirname "$0")/channel.sh" --every-phase "$@"
