#!/bin/sh
# interop-test.sh — specification for tools/interop.sh.  It runs this
# workspace's interop.sh on a fixture workspace shaped like this one:
# a packetd whose library, linbpq, digipeat and jnos2 tests are
# ignored, with a simulation module among them, and a twgpu and a
# twmodem psk_clean whose ignored tests fail if anything runs them.
# The fixture's tests check that PACKETD_BIN holds the built packetd and
# that LINBPQ_BIN and JNOS2_BIN name what they should.  LinBPQ and
# JNOS2 are stubs: found in the cache, built from a stub LINBPQ_SRC,
# named by LINBPQ_BIN and JNOS2_BIN, or missing.  No LinBPQ, JNOS2 or
# packetd is started.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked, 1 = this
# script failed.
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE LINBPQ_BIN LINBPQ_SRC JNOS2_BIN JNOS2_SRC
fixture=$(mktemp -d) || exit 1
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

f=$fixture
mkdir -p "$f/tools" "$f/packetd/src" "$f/packetd/tests" "$f/twgpu/src" \
  "$f/twmodem/src" "$f/twmodem/tests" "$f/stubs/linbpq" "$f/stubs/empty" \
  "$f/stubs/linbpq-src" || exit 1
cp tools/interop.sh tools/test-report.jq tools/diagnostics.jq "$f/tools/" || exit 1
printf '#!/bin/sh\nexit 1\n' >"$f/stubs/linbpq/linbpq"
printf '#!/bin/sh\nexit 1\n' >"$f/stubs/jnos"
chmod +x "$f/stubs/linbpq/linbpq" "$f/stubs/jnos"
# LinBPQ's build links the binary, then fails at its setcap.
printf 'linbpq:\n\tprintf "#!/bin/sh\\n" >linbpq && chmod +x linbpq && false\n' \
  >"$f/stubs/linbpq-src/makefile"

cat >"$f/Cargo.toml" <<'EOF'
[workspace]
members = ["packetd", "twgpu", "twmodem"]
resolver = "2"
EOF
for p in packetd twgpu twmodem; do
  printf '[package]\nname = "%s"\nversion = "0.0.0"\nedition = "2021"\n' "$p" \
    >"$f/$p/Cargo.toml"
done
: >"$f/twmodem/src/lib.rs"
echo 'fn main() {}' >"$f/packetd/src/main.rs"
cat >"$f/packetd/src/lib.rs" <<'EOF'
#[test]
#[ignore]
fn a_finds_packetd_where_packetd_bin_says() {
    let dir = std::env::var("PACKETD_BIN").unwrap();
    assert!(std::path::Path::new(&dir).join("packetd").is_file());
}

#[test]
#[ignore]
fn z_kills_the_runner_when_asked() {
    if std::env::var_os("FIXTURE_KILL").is_some() {
        let runner = std::os::unix::process::parent_id().to_string();
        std::process::Command::new("kill").args(["-KILL", &runner]).status().unwrap();
    }
}

#[cfg(test)]
mod sim_tests {
    #[test]
    #[ignore]
    fn seeds() {
        panic!("tools/sim.sh runs the seeds");
    }
}
EOF
for t in linbpq digipeat; do
  cat >"$f/packetd/tests/$t.rs" <<'EOF'
#[test]
#[ignore]
fn stands_linbpq_up() {
    let dir = std::env::var("LINBPQ_BIN").unwrap();
    assert!(std::path::Path::new(&dir).join("linbpq").is_file());
}
EOF
done
cat >"$f/packetd/tests/jnos2.rs" <<'EOF'
#[test]
#[ignore]
fn stands_jnos2_up() {
    assert!(std::path::Path::new(&std::env::var("JNOS2_BIN").unwrap()).is_file());
}
EOF
cat >"$f/twgpu/src/lib.rs" <<'EOF'
#[test]
#[ignore]
fn needs_a_gpu() {
    panic!("no GPU here");
}
EOF
cat >"$f/twmodem/tests/psk_clean.rs" <<'EOF'
#[test]
#[ignore]
fn a_known_failure() {
    panic!("known failure");
}
EOF
git -C "$f" init -q || exit 1

# run NAME [VAR=VALUE]...: interop.sh in the fixture, with a fresh
# TMPDIR for its caches, under the environment given.
run() {
  tmp="$f/tmp-$1"
  shift
  mkdir -p "$tmp"
  got=$(cd "$f" && env TMPDIR="$tmp" CARGO_TARGET_DIR="$f/target" "$@" tools/interop.sh 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}

mkdir -p "$f/tmp-cached/linbpq-interop-build" "$f/tmp-cached/jnos2-interop-build"
cp "$f/stubs/linbpq/linbpq" "$f/tmp-cached/linbpq-interop-build/"
cp "$f/stubs/jnos" "$f/tmp-cached/jnos2-interop-build/"
cached=$(run cached LINBPQ_SRC=/nonexistent JNOS2_SRC=/nonexistent)
built=$(run built LINBPQ_SRC="$f/stubs/linbpq-src" JNOS2_BIN="$f/stubs/jnos")
no_linbpq=$(run no-linbpq LINBPQ_SRC="$f/nonexistent" JNOS2_BIN="$f/stubs/jnos")
neither=$(run neither LINBPQ_BIN="$f/stubs/empty" JNOS2_SRC="$f/nonexistent")
killed=$(run killed LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" FIXTURE_KILL=1)
mkdir "$f/.config"
printf '[profile.default]\nfail-fast = "sometimes"\n' >"$f/.config/nextest.toml"
rejected=$(run rejected LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos")

report=$(jq -nc --arg f "$f" --argjson cached "$cached" --argjson built "$built" \
  --argjson no_linbpq "$no_linbpq" --argjson neither "$neither" \
  --argjson killed "$killed" --argjson rejected "$rejected" '
  def counts: {status, blocked: .report.blocked,
               passed: .report.tests.passed, failed: .report.tests.failed,
               nextest: .report.nextest.status};
  def found: {packetd: .report.packetd, linbpq: .report.linbpq, jnos2: .report.jnos2,
              missing: .report.missing,
              missing_dependency: .report.tests.missing_dependency};
  def skipped: ["packetd sim_tests::seeds", "twgpu needs_a_gpu",
                "twmodem::psk_clean a_known_failure"];
  def needs($binary; $test; $needs): {test: "packetd::\($binary) \($test)", needs: $needs};
  [
    {name: "every ignored test runs serially but the skipped, which are named",
     got: ($cached | counts + {skipped: .report.tests.skipped}),
     want: {status: 0, blocked: false, passed: 5, failed: 0, nextest: 0,
            skipped: skipped}},
    {name: "LinBPQ and JNOS2 already in the cache are used, and packetd is built",
     got: ($cached | found),
     want: {packetd: "\($f)/target/debug",
            linbpq: "\($f)/tmp-cached/linbpq-interop-build",
            jnos2: "\($f)/tmp-cached/jnos2-interop-build/jnos",
            missing: {}, missing_dependency: []}},
    {name: "LinBPQ is built from LINBPQ_SRC into the cache, its setcap failing",
     got: ($built | counts + found),
     want: {status: 0, blocked: false, passed: 5, failed: 0, nextest: 0,
            packetd: "\($f)/target/debug",
            linbpq: "\($f)/tmp-built/linbpq-interop-build",
            jnos2: "\($f)/stubs/jnos", missing: {}, missing_dependency: []}},
    {name: "no LinBPQ source blocks its tests as a missing dependency, and the rest run",
     got: ($no_linbpq | counts + found),
     want: {status: 2, blocked: true, passed: 3, failed: 0, nextest: 0,
            packetd: "\($f)/target/debug", linbpq: null, jnos2: "\($f)/stubs/jnos",
            missing: {linbpq: "no LinBPQ source at \($f)/nonexistent (set LINBPQ_SRC or LINBPQ_BIN)"},
            missing_dependency: [needs("digipeat"; "stands_linbpq_up"; "linbpq"),
                                 needs("linbpq"; "stands_linbpq_up"; "linbpq")]}},
    {name: "a LINBPQ_BIN with nothing built and no JNOS2 source block both",
     got: ($neither | counts + found),
     want: {status: 2, blocked: true, passed: 2, failed: 0, nextest: 0,
            packetd: "\($f)/target/debug", linbpq: null, jnos2: null,
            missing: {linbpq: "LINBPQ_BIN=\($f)/stubs/empty holds no built linbpq",
                      jnos2: "no JNOS2 source at \($f)/nonexistent (set JNOS2_SRC or JNOS2_BIN)"},
            missing_dependency: [needs("digipeat"; "stands_linbpq_up"; "linbpq"),
                                 needs("linbpq"; "stands_linbpq_up"; "linbpq"),
                                 needs("jnos2"; "stands_jnos2_up"; "jnos2")]}},
    {name: "a nextest killed partway blocks with its status",
     got: ($killed | counts),
     want: {status: 2, blocked: true, passed: 1, failed: 0, nextest: 137}},
    {name: "a nextest config nextest rejects blocks and says why",
     got: ($rejected | counts
           + {why: (.report.nextest.stderr // "" | split("\n")
                    | map(select(length > 0)) | last)}),
     want: {status: 2, blocked: true, passed: 0, failed: 0, nextest: 96,
            why: "  profile.default.fail-fast: invalid type: string \"sometimes\", expected a boolean or { max-fail = ... }"}}
  ]
  | map(select(.got != .want) | {name, got, want}) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end
' 2>&1)
status=$?
if printf '%s' "$report" | jq -e 'objects' >/dev/null 2>&1; then
  printf '%s\n' "$report"
  exit $status
fi
jq -nc --arg error "$report" '{blocked: true, error: $error}'
exit 2
