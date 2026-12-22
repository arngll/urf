# helper-target.sh — sourced by the check scripts that build a helper
# with cargo.  A direct `cargo llvm-cov` exports CARGO_LLVM_COV and its
# instrumenting RUSTC_WRAPPER but no target directory, so a helper
# built under it would be written, instrumented, to target/release.
# Cargo's fingerprint does not include the wrapper, so later ordinary
# runs would use that instrumented binary.  The helper is therefore built
# in the target directory that cargo-llvm-cov itself uses, as
# tools/coverage.sh does.
if [ -n "${CARGO_LLVM_COV-}" ] && [ -z "${CARGO_TARGET_DIR-}" ]; then
    CARGO_TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)/llvm-cov-target"
    export CARGO_TARGET_DIR
fi
