#!/bin/sh
# commit.sh — commit the working copy with jj if the build is clean.
# Runs verify-build.sh over the crates named with -p (default: the whole
# workspace), and commits only if it passes.
# Usage: echo "message" | tools/commit.sh [-p CRATE]...
#        tools/commit.sh [-p CRATE]... message.txt
# Exit 0 = committed, exit 2 = blocked by verify-build.
# verify-build.sh runs cargo fmt and clippy --fix, so the working copy
# may be modified before the commit. This is intentional.
# Recovery: if jj describe succeeds but a later step fails, the description
# is already applied to @. Fix the issue, then: jj bookmark set main -r @ && jj new
packages=
while [ $# -gt 0 ]; do
  case $1 in
    -p|--package) packages="$packages -p $2"; shift 2 ;;
    -p?*) packages="$packages -p ${1#-p}"; shift ;;
    *) break ;;
  esac
done

# shellcheck disable=SC2086 # $packages is words: -p CRATE ...
"$(dirname "$0")/verify-build.sh" $packages \
  && cat "$@" | jj describe --quiet --stdin \
  && jj bookmark set --quiet main -r @ \
  && jj new --quiet
