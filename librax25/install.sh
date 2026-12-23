#!/bin/sh
# SPDX-License-Identifier: ISC
set -eu

if [ $# -ne 2 ]; then
  echo "usage: install.sh LIBRARY PREFIX" >&2
  exit 2
fi
library=$1
prefix=$2
headers=$(dirname "$0")/include/netax25

mkdir -p "$prefix/lib/rax25" "$prefix/include/rax25/netax25"

cp "$library" "$prefix/lib/librax25.so.new"
chmod 755 "$prefix/lib/librax25.so.new"
mv -f "$prefix/lib/librax25.so.new" "$prefix/lib/librax25.so"
ln -sf ../librax25.so "$prefix/lib/rax25/libax25.so"
ln -sf ../librax25.so "$prefix/lib/rax25/libax25io.so"

cp "$headers"/*.h "$prefix/include/rax25/netax25/"
chmod 644 "$prefix/include/rax25/netax25"/*.h
