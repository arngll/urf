#!/bin/sh
# SPDX-License-Identifier: ISC
export PATH=$PATH:/usr/sbin:/sbin
command -v direwolf >/dev/null ||
  { echo "the guest has no direwolf; install Debian's package of that name" >&2; exit 1; }
modinfo snd-aloop >/dev/null 2>&1 ||
  { echo "the guest's kernel $(uname -r) has no snd-aloop module" >&2; exit 1; }

pkill -x direwolf || true
for _ in $(seq 1 50); do
  pgrep -x direwolf >/dev/null || break
  sleep 0.1
done
source=/sys/module/snd_aloop/parameters/timer_source
if [ -e "$source" ] && [ "$(cut -d, -f1 "$source")" != hrtimer ]; then
  until rmmod snd_aloop 2>/dev/null; do
    tries=$((${tries:-0} + 1))
    [ "$tries" -lt 100 ] || { echo "rmmod snd_aloop: still in use" >&2; exit 1; }
    sleep 0.1
  done
fi
[ -e "$source" ] || modprobe snd-aloop timer_source=hrtimer pcm_substreams=2
