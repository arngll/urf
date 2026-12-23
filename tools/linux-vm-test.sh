#!/bin/sh
cd "$(dirname "$0")/.." || exit 1

unset LINUX_VM LINUX_VM_BOOT_SECONDS LINUX_VM_STOP_SECONDS LINUX_VM_FOR
fixture=$(mktemp -d) || exit 1
sleeper=
user=
trap 'pkill -KILL -f "$fixture/bin/qemu-system-sleeper" 2>/dev/null; [ -z "$sleeper" ] || kill "$sleeper" 2>/dev/null; [ -z "$user" ] || kill "$user" 2>/dev/null; rm -rf "$fixture"' EXIT HUP INT TERM

f=$fixture
mkdir -p "$f/bin" "$f/vm" || exit 1
: >"$f/vm/ssh_config"
: >"$f/vm/disk.qcow2"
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
[ ! -e "$f/qemu-stays" ] || trap '' TERM
nohup "$f/bin/qemu-system-sleeper" 600 3<disk.qcow2 >/dev/null 2>&1 &
echo \$! >"\$pidfile"
EOF
cat >"$f/bin/ssh" <<EOF
#!/bin/sh
for last; do :; done
printf '%s\n' "\$last" >>"$f/ssh-commands"
[ -e "$f/guest-up" ] || exit 255
case \$last in
  'ip link show ax0') [ -e "$f/ax0" ] ;;
  'sudo sh /home/ham/guest/up.sh')
    [ ! -e "$f/up-fails" ] || { echo "modprobe: FATAL: Module ax25 not found."; exit 1; }
    : >"$f/ax0"
    ;;
  *) exit 0 ;;
esac
EOF
chmod +x "$f/bin/qemu-system-x86_64" "$f/bin/ssh"

run() {
  got=$(env PATH="$f/bin:$PATH" LINUX_VM_BOOT_SECONDS=2 "$@" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}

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

touch "$f/guest-up" "$f/up-fails"
unset_up=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh start)
unset_up_running=$(running)

rm -f "$f/up-fails"
run env LINUX_VM="$f/vm" tools/linux-vm.sh start >/dev/null
rm -f "$f/ax0"
touch "$f/up-fails"
warm_unset_up=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh start)
warm_unset_up_running=$(running)
rm -f "$f/up-fails" "$f/guest-up"
warm_silent=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh start)
warm_silent_running=$(running)
run env LINUX_VM="$f/vm" tools/linux-vm.sh stop >/dev/null

env PATH="$f/bin:$PATH" LINUX_VM="$f/vm" LINUX_VM_BOOT_SECONDS=60 \
  tools/linux-vm.sh start >"$f/interrupted" 2>/dev/null &
starting=$!
for _ in $(seq 1 100); do
  [ "$(running)" = false ] || break
  sleep 0.1
done
interrupted_booting=$(running)
kill -TERM "$starting"
wait "$starting"
interrupted=$(jq -c --argjson status "$?" '{status: $status, report: .}' "$f/interrupted")
interrupted_running=$(running)

touch "$f/guest-up"
"$(command -v sleep)" 600 &
user=$!
used=$(run env LINUX_VM="$f/vm" LINUX_VM_FOR="$user" tools/linux-vm.sh start)
used_again=$(run env LINUX_VM="$f/vm" LINUX_VM_FOR="$user" tools/linux-vm.sh start)
used_start=$(run env LINUX_VM="$f/vm" LINUX_VM_FOR=$$ tools/linux-vm.sh start)
used_stop=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh stop)
used_running=$(running)
used_pid=$(cat "$f/vm/qemu.pid")
user_stop=$(run env LINUX_VM="$f/vm" LINUX_VM_FOR="$user" tools/linux-vm.sh stop)

run env LINUX_VM="$f/vm" LINUX_VM_FOR="$user" tools/linux-vm.sh start >/dev/null
left_pid=$(cat "$f/vm/qemu.pid")
kill "$user"
wait "$user" 2>/dev/null
left_stop=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh stop)
gone=$(run env LINUX_VM="$f/vm" LINUX_VM_FOR="$user" tools/linux-vm.sh start)
gone_running=$(running)
gone_user=$user
user=

touch "$f/qemu-stays"
run env LINUX_VM="$f/vm" tools/linux-vm.sh start >/dev/null
stays_pid=$(cat "$f/vm/qemu.pid")
stays=$(run env LINUX_VM="$f/vm" LINUX_VM_STOP_SECONDS=1 tools/linux-vm.sh stop)
kill -KILL "$stays_pid"
rm -f "$f/qemu-stays" "$f/guest-up"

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
kill "$sleeper"

"$f/bin/qemu-system-sleeper" 600 &
sleeper=$!
echo "$sleeper" >"$f/vm/qemu.pid"
other_status=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh status)
other_stop=$(run env LINUX_VM="$f/vm" tools/linux-vm.sh stop)
other_alive=false
kill -0 "$sleeper" 2>/dev/null && other_alive=true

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
  --argjson stale_alive "$stale_alive" \
  --argjson other_status "$other_status" --argjson other_stop "$other_stop" \
  --argjson other_alive "$other_alive" \
  --argjson unset_up "$unset_up" --argjson unset_up_running "$unset_up_running" \
  --argjson warm_unset_up "$warm_unset_up" \
  --argjson warm_unset_up_running "$warm_unset_up_running" \
  --argjson warm_silent "$warm_silent" --argjson warm_silent_running "$warm_silent_running" \
  --argjson interrupted_booting "$interrupted_booting" --argjson interrupted "$interrupted" \
  --argjson interrupted_running "$interrupted_running" \
  --argjson used "$used" --argjson used_again "$used_again" --argjson used_start "$used_start" \
  --argjson used_stop "$used_stop" --argjson used_running "$used_running" \
  --argjson used_pid "$used_pid" --argjson user_stop "$user_stop" \
  --argjson left_pid "$left_pid" --argjson left_stop "$left_stop" \
  --argjson gone "$gone" --argjson gone_running "$gone_running" --argjson gone_user "$gone_user" \
  --argjson stays_pid "$stays_pid" --argjson stays "$stays" '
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
            alive: true}},
    {name: "a pid file naming the QEMU of another guest is not a running guest, and stop leaves it",
     got: {status: $other_status, stop: $other_stop, alive: $other_alive},
     want: {status: {status: 2, report: {dir: "\($f)/vm", present: true, running: false, pid: null,
                                        answers: false, blocked: true}},
            stop: {status: 0, report: {dir: "\($f)/vm", stopped: false, pid: null}},
            alive: true}},
    {name: "an up.sh that fails blocks start with what it said, and the QEMU it started is stopped",
     got: {result: $unset_up, running: $unset_up_running},
     want: {result: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                                        error: "the guest\u0027s up.sh failed: modprobe: FATAL: Module ax25 not found."}},
            running: false}},
    {name: "a guest already running is left running when up.sh fails or it does not answer",
     got: {up: $warm_unset_up, up_running: $warm_unset_up_running,
           silent: $warm_silent, silent_running: $warm_silent_running},
     want: {up: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                                    error: "the guest\u0027s up.sh failed: modprobe: FATAL: Module ax25 not found."}},
            up_running: true,
            silent: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                                        error: "the guest did not answer ssh within 2 seconds"}},
            silent_running: true}},
    {name: "a signal while the guest boots blocks start, and the QEMU it started is stopped",
     got: {booting: $interrupted_booting, result: $interrupted, running: $interrupted_running},
     want: {booting: true,
            result: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                                        error: "a signal ended the start"}},
            running: false}},
    {name: "while the process a guest was started for lives, only it may start or stop the guest",
     got: {start: $used, again: $used_again, other_start: $used_start, other_stop: $used_stop,
           running: $used_running, stop: $user_stop},
     want: {start: {status: 0, report: {dir: "\($f)/vm", started: true, up: true, blocked: false}},
            again: {status: 0, report: {dir: "\($f)/vm", started: false, up: false, blocked: false}},
            other_start: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                                             error: "process \($gone_user) is using the guest"}},
            other_stop: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                                            error: "process \($gone_user) is using the guest"}},
            running: true,
            stop: {status: 0, report: {dir: "\($f)/vm", stopped: true, pid: $used_pid}}}},
    {name: "once the process a guest was started for has gone, anyone may stop the guest",
     got: $left_stop,
     want: {status: 0, report: {dir: "\($f)/vm", stopped: true, pid: $left_pid}}},
    {name: "start for a process that has gone blocks, and the QEMU it started is stopped",
     got: {result: $gone, running: $gone_running},
     want: {result: {status: 2, report: {dir: "\($f)/vm", blocked: true,
                                        error: "process \($gone_user), which the guest is for, has gone"}},
            running: false}},
    {name: "a QEMU that does not exit makes stop fail and say so",
     got: $stays,
     want: {status: 1, report: {dir: "\($f)/vm", stopped: false, pid: $stays_pid,
                               error: "QEMU, process \($stays_pid), did not exit within 1 seconds"}}}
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
