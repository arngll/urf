# helper-target.sh — sourced by the gate scripts that build a helper
# with cargo.  A direct `cargo llvm-cov` exports CARGO_LLVM_COV and its
# instrumenting RUSTC_WRAPPER but no target directory, so a helper
# built under it would land instrumented in target/release, where
# cargo's fingerprint, blind to the wrapper, hands it to later plain
# runs.  Build it instead into the coverage target cargo-llvm-cov
# itself uses, as tools/coverage.sh does.
if [ -n "${CARGO_LLVM_COV-}" ] && [ -z "${CARGO_TARGET_DIR-}" ]; then
    CARGO_TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)/llvm-cov-target"
    export CARGO_TARGET_DIR
fi
