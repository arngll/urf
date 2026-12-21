#!/bin/sh
# linux-vm-test.sh — specification for tools/linux-vm.sh.  It runs the
# script on a fixture directory with stubs for qemu-system-x86_64 and
# ssh first on PATH: the QEMU stub records its arguments and directory
# and leaves a process whose command line names qemu-system behind, its
# pid in the pid file it was given; the ssh stub records each command,
# answers only while the fixture says the guest is up, and has ax0 once
# up.sh has run.  No QEMU is started and no guest is reached.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked, 1 = this
# script failed.
cd "$(dirname "$0")/.." || exit 1

unset LINUX_VM LINUX_VM_BOOT_SECONDS
fixture=$(mktemp -d) || exit 1
sleeper=
trap 'pkill -f "$fixture/bin/qemu-system-sleeper" 2>/dev/null; [ -z "$sleeper" ] || kill "$sleeper" 2>/dev/null; rm -rf "$fixture"' EXIT HUP INT TERM

f=$fixture
mkdir -p "$f/bin" "$f/vm" || exit 1
: >"$f/vm/ssh_config"
cp "$(command -v sleep)" "$f/bin/qemu-system-sleeper" || exit 1
cat >"$f/bin/qemu-system-x86_64" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >"$f/qemu-args"
pwd >"$f/qemu-cwd"
[ ! -e "$f/qemu-fails" ] || { echo "qemu-system-x86_64: -enable-kvm: failed to initialize kvm" >&2; exit 1; }
pidfile=
while [ \$# -gt 0 ]; do
  [ "\$1" != -pidfile ] || pidfile=\$2
  shift
done
nohup "$f/bin/qemu-system-sleeper" 600 >/dev/null 2>&1 &
echo \$! >"\$pidfile"
EOF
cat >"$f/bin/ssh" <<EOF
#!/bin/sh
for last; do :; done
printf '%s\n' "\$last" >>"$f/ssh-commands"
[ -e "$f/guest-up" ] || exit 255
case \$last in
  'ip link show ax0') [ -e "$f/ax0" ] ;;
  'sudo sh /home/ham/guest/up.sh') : >"$f/ax0" ;;
  *) exit 0 ;;
esac
EOF
chmod +x "$f/bin/qemu-system-x86_64" "$f/bin/ssh"

# run ARGS...: linux-vm.sh with the stubs first on PATH, as JSON with
# its exit status.
run() {
  got=$(env PATH="$f/bin:$PATH" LINUX_VM_BOOT_SECONDS=2 "$@" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}

# commands: what the ssh stub was asked since the last call, and forget it.
commands() {
  jq -Rsc 'split("\n") | map(select(length > 0))' "$f/ssh-commands" 2>/dev/null || echo '[]'
  rm -f "$f/ssh-commands"
}

running() {
  pid=$(cat "$f/vm/qemu.pid" 2>/dev/null) && [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null &&
    echo true || echo false
}

absent_status=$(run env LINUX_VM="$f/none" tools/linux-vm.sh status)
absent_start=$(run env LINUX_VM="$f/none" tools/linux-vm.sh start)

touch "$f/guest-up"
cold=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh start)
cold_commands=$(commands)
qemu_args=$(cat "$f/qemu-args")
qemu_cwd=$(cat "$f/qemu-cwd")
cold_running=$(running)

warm=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh start)
warm_commands=$(commands)
status_up=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh status)
up_pid=$(cat "$f/vm/qemu.pid")
commands >/dev/null

stopped=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh stop)
stopped_running=$(running)
status_down=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh status)
stop_again=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh stop)

rm -f "$f/guest-up" "$f/ax0"
silent=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh start)
silent_running=$(running)

touch "$f/qemu-fails"
refused=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh start)
rm -f "$f/qemu-fails"

"$(command -v sleep)" 600 &
sleeper=$!
echo "$sleeper" >"$f/vm/qemu.pid"
stale_status=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh status)
stale_stop=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh stop)
stale_alive=false
kill -0 "$sleeper" 2>/dev/null && stale_alive=true

report=$(jq -nc --arg f "$f" \
  --argjson absent_status "$absent_status" --argjson absent_start "$absent_start" \
  --argjson cold "$cold" --argjson cold_commands "$cold_commands" \
  --arg qemu_args "$qemu_args" --arg qemu_cwd "$qemu_cwd" --argjson cold_running "$cold_running" \
  --argjson warm "$warm" --argjson warm_commands "$warm_commands" \
  --argjson status_up "$status_up" --argjson up_pid "$up_pid" \
  --argjson stopped "$stopped" --argjson stopped_running "$stopped_running" \
  --argjson status_down "$status_down" --argjson stop_again "$stop_again" \
  --argjson silent "$silent" --argjson silent_running "$silent_running" \
  --argjson refused "$refused" \
  --argjson stale_status "$stale_status" --argjson stale_stop "$stale_stop" \
  --argjson stale_alive "$stale_alive" '
  [
    {name: "status without the directory says so and blocks",
     got: $absent_status,
     want: {status: 2, report: {dir: "\($f)/none", present: false, running: false, pid: null,
                               answers: false, blocked: true}}},
    {name: "start without the directory blocks and says why",
     got: $absent_start,
     want: {status: 2, report: {dir: "\($f)/none", blocked: true,
                               error: "no Linux VM at \($f)/none (set LINUX_VM)"}}},
    {name: "start runs QEMU as the README does, from the directory, waits for ssh and runs up.sh",
     got: {result: $cold, commands: $cold_commands, args: $qemu_args, cwd: $qemu_cwd,
           running: $cold_running},
     want: {result: {status: 0, report: {dir: "\($f)/vm", started: true, up: true, blocked: false}},
            commands: ["true", "ip link show ax0", "sudo sh /home/ham/guest/up.sh"],
            args: "-enable-kvm -cpu host -m 4096 -smp 4 -display none -serial file:console.log -drive file=disk.qcow2,if=virtio -drive file=seed.iso,media=cdrom -netdev user,id=n0,hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=udp:127.0.0.1:10193-:10093 -device virtio-net-pci,netdev=n0 -daemonize -pidfile qemu.pid",
            cwd: "\($f)/vm", running: true}},
    {name: "start on a guest that is up starts nothing and leaves ax0 alone",
     got: {result: $warm, commands: $warm_commands},
     want: {result: {status: 0, report: {dir: "\($f)/vm", started: false, up: false, blocked: false}},
            commands: ["true", "ip link show ax0"]}},
    {name: "status names the QEMU the pid file names and says the guest answers",
     got: $status_up,
     want: {status: 0, report: {dir: "\($f)/vm", present: true, running: true, pid: $up_pid,
                               answers: true, blocked: false}}},
    {name: "stop ends that QEMU",
     got: {result: $stopped, running: $stopped_running, status: $status_down},
     want: {result: {status: 0, report: {dir: "\($f)/vm", stopped: true, pid: $up_pid}},
            running: false,
            status: {status: 2, report: {dir: "\($f)/vm", present: true, running: false, pid: null,
                                        answers: false, blocked: true}}}},
    {name: "stop with no QEMU running stops nothing",
     got: $stop_again,
     want: {status: 0, report: {dir: "\($f)/vm", stopped: false, pid: null}}},
    {name: "a guest that never answers blocks start, and the QEMU it started is stopped",
     got: {result: $silent, running: $silent_running},
     want: {result: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                                        error: "the guest did not answer ssh within 2 seconds"}},
            running: false}},
    {name: "a QEMU that does not start blocks start with what it said",
     got: $refused,
     want: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                               error: "QEMU did not start: qemu-system-x86_64: -enable-kvm: failed to initialize kvm"}}},
    {name: "a pid file naming a process that is not QEMU is not a running guest, and stop leaves it",
     got: {status: $stale_status, stop: $stale_stop, alive: $stale_alive},
     want: {status: {status: 2, report: {dir: "\($f)/vm", present: true, running: false, pid: null,
                                        answers: false, blocked: true}},
            stop: {status: 0, report: {dir: "\($f)/vm", stopped: false, pid: null}},
            alive: true}}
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
