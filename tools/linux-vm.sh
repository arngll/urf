#!/bin/sh
# linux-vm.sh — the QEMU guest that packetd's live tests against the
# Linux kernel's AX.25, NET/ROM and ROSE run on (packetd/tests/linux.rs):
# whether it is up, starting it, and stopping it.
#
#   tools/linux-vm.sh status|start|stop
#
# The guest is the directory LINUX_VM names, /home/cross/tmp/linux-vm
# by default.  Its README.txt says how the image was built, how QEMU
# runs it and how the guest is reached; this script does not build it.
#
#   status  whether the directory is there, whether the QEMU that its
#           qemu.pid names is running, and whether the guest answers ssh.
#   start   starts QEMU as the README does when none is running, waits
#           for the guest to answer, and runs the guest's up.sh unless
#           ax0 is already there.  Safe on a guest that is up.  A guest
#           that does not answer within LINUX_VM_BOOT_SECONDS (180 by
#           default) blocks, and the QEMU started for it is stopped.
#   stop    stops the QEMU that qemu.pid names and waits for it to exit.
#
# A pid file naming a process that is not QEMU is not a running guest,
# and stop leaves that process alone.
#
# Emits JSON; exit 0 = done (for status, the guest answers), 2 =
# blocked (no directory, QEMU did not start, the guest did not answer,
# up.sh failed, or for status a guest that is not up), 1 = this script
# failed.

dir=${LINUX_VM:-/home/cross/tmp/linux-vm}
boot_seconds=${LINUX_VM_BOOT_SECONDS:-180}

usage() {
  jq -nc '{blocked: true, error: "usage: tools/linux-vm.sh status|start|stop"}'
  exit 2
}

blocked() {
  jq -nc --arg dir "$dir" --arg error "$1" '{dir: $dir, blocked: true, error: $error}'
  exit 2
}

# qemu_pid: the pid in qemu.pid, when a QEMU is running under it.
qemu_pid() {
  pid=$(cat "$dir/qemu.pid" 2>/dev/null) || return 1
  case $pid in '' | *[!0-9]*) return 1 ;; esac
  tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null | grep -q qemu-system || return 1
  echo "$pid"
}

guest() {
  ssh -F "$dir/ssh_config" -o BatchMode=yes -o ConnectTimeout=5 axvm "$@"
}

answers() {
  guest true </dev/null >/dev/null 2>&1
}

stop_qemu() {
  kill "$1" 2>/dev/null
  for _ in $(seq 1 60); do
    kill -0 "$1" 2>/dev/null || return 0
    sleep 0.5
  done
  return 1
}

status() {
  present=false
  running=false
  pid=
  up=false
  [ -d "$dir" ] && present=true
  if pid=$(qemu_pid); then
    running=true
    answers && up=true
  fi
  jq -nc --arg dir "$dir" --argjson present "$present" --argjson running "$running" \
    --arg pid "$pid" --argjson answers "$up" \
    '{dir: $dir, present: $present, running: $running,
      pid: (if $pid == "" then null else ($pid | tonumber) end),
      answers: $answers, blocked: ($answers | not)}'
  [ "$up" = true ] || exit 2
}

start() {
  [ -d "$dir" ] || blocked "no Linux VM at $dir (set LINUX_VM)"
  started=false
  if ! qemu_pid >/dev/null; then
    out=$(
      cd "$dir" && qemu-system-x86_64 -enable-kvm -cpu host -m 4096 -smp 4 -display none \
        -serial file:console.log -drive file=disk.qcow2,if=virtio \
        -drive file=seed.iso,media=cdrom \
        -netdev user,id=n0,hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=udp:127.0.0.1:10193-:10093 \
        -device virtio-net-pci,netdev=n0 -daemonize -pidfile qemu.pid 2>&1
    ) || blocked "QEMU did not start: $out"
    started=true
  fi
  deadline=$(($(date +%s) + boot_seconds))
  until answers; do
    if [ "$(date +%s)" -ge "$deadline" ]; then
      [ "$started" = false ] || stop_qemu "$(qemu_pid)"
      blocked "the guest did not answer ssh within $boot_seconds seconds"
    fi
    sleep 1
  done
  up=false
  if ! guest 'ip link show ax0' </dev/null >/dev/null 2>&1; then
    out=$(guest 'sudo sh /home/ham/guest/up.sh' </dev/null 2>&1) ||
      blocked "the guest's up.sh failed: $out"
    up=true
  fi
  jq -nc --arg dir "$dir" --argjson started "$started" --argjson up "$up" \
    '{dir: $dir, started: $started, up: $up, blocked: false}'
}

stop() {
  stopped=false
  if pid=$(qemu_pid); then
    stop_qemu "$pid" || exit 1
    stopped=true
  else
    pid=
  fi
  jq -nc --arg dir "$dir" --argjson stopped "$stopped" --arg pid "$pid" \
    '{dir: $dir, stopped: $stopped, pid: (if $pid == "" then null else ($pid | tonumber) end)}'
}

[ $# -eq 1 ] || usage
case $1 in
  status) status ;;
  start) start ;;
  stop) stop ;;
  *) usage ;;
esac
