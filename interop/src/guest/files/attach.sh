#!/bin/sh
# SPDX-License-Identifier: ISC
export PATH=$PATH:/usr/sbin:/sbin
terminal=$1
call=$2
printf 'dw0\t%s\t1200\t255\t2\tDirewolf over audio\n' "$call" >>/etc/ax25/axports
kissattach "$terminal" dw0 >/tmp/urf/kissattach.out 2>&1 </dev/null ||
  { cat /tmp/urf/kissattach.out >&2; exit 1; }
kissparms -c 1 -p dw0
