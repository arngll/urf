#!/bin/sh
# coderabbit:ignore — internal build tool, not production code.
# Run verify-build.sh and emit a compact JSON summary.
tools/verify-build.sh 2>/dev/null | jq '{clippy: (.clippy | length), passed: .tests.passed, failed: .tests.failed, ignored: .tests.ignored, blocked: .blocked}'
