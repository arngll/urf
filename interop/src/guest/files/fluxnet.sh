#!/bin/sh
# SPDX-License-Identifier: ISC
export PATH=$PATH:/usr/sbin:/sbin
fluxnet=/home/ham/fluxnet/_build/prod/rel/fluxnet/bin/fluxnet
[ -x "$fluxnet" ] ||
  { echo "the guest has no FluxNet release; build one in /home/ham/fluxnet with MIX_ENV=prod mix release" >&2; exit 1; }

pkill -x ax25ipd || true
for _ in $(seq 1 50); do
  pgrep -x ax25ipd >/dev/null || break
  sleep 0.1
done
export FLUXNET_CONFIG="$1" FLUXNET_DATA=/tmp/urf/fluxnet
exec setpriv --reuid ham --regid ham --init-groups env HOME=/home/ham "$fluxnet" start
