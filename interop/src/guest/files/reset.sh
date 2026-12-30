#!/bin/sh
# SPDX-License-Identifier: ISC
export PATH=$PATH:/usr/sbin:/sbin
here=$(cd "$(dirname "$0")" && pwd)
cd "$here" || exit 1

pkill -f "^$here/bin/" || true
pkill -x netromd || true
pkill -x kissattach || true
pkill -x ax25ipd || true
pkill -u ham -x beam.smp || true
for _ in $(seq 1 50); do
  pgrep -f "^$here/bin/" >/dev/null || pgrep -x kissattach >/dev/null ||
    pgrep -x ax25ipd >/dev/null || pgrep -x netromd >/dev/null ||
    pgrep -u ham -x beam.smp >/dev/null || break
  sleep 0.1
done
pkill -KILL -f "^$here/bin/" || true
for module in rose netrom mkiss ax25; do
  until ! lsmod | grep -q "^$module " || rmmod "$module" 2>/dev/null; do
    tries=$((${tries:-0} + 1))
    [ "$tries" -lt 100 ] || { echo "rmmod $module: still in use" >&2; exit 1; }
    sleep 0.1
  done
done
rm -rf /tmp/urf
mkdir -p /tmp/urf "$here/bin"
chmod 1777 /tmp/urf
dmesg -C
cp "$here/nrbroadcast" /etc/ax25/nrbroadcast
sh /home/ham/guest/up.sh >/tmp/urf/up.out 2>&1 || { cat /tmp/urf/up.out >&2; exit 1; }
for _ in 1 2 3 4; do
  beacon -s ax0 reset
  sleep 0.5
done
for source in *.c; do
  program=bin/${source%.c}
  [ -x "$program" ] && cmp -s "$source" "$program.c" && continue
  gcc -Wall -Werror -O2 -o "$program" "$source" && cp "$source" "$program.c" || exit 1
done
