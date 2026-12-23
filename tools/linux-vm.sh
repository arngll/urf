#!/bin/sh

dir=${LINUX_VM:-/home/cross/tmp/linux-vm}
boot_seconds=${LINUX_VM_BOOT_SECONDS:-180}
stop_seconds=${LINUX_VM_STOP_SECONDS:-30}
user=${LINUX_VM_FOR:-}

usage() {
  jq -nc '{blocked: true, error: "usage: tools/linux-vm.sh status|start|stop"}'
  exit 2
}

blocked() {
  jq -nc --arg dir "$dir" --arg error "$1" '{dir: $dir, blocked: true, error: $error}'
  exit 2
}

lock() {
  [ -d "$dir" ] || blocked "no Linux VM at $dir (set LINUX_VM)"
  exec 9>"$dir/lock"
  flock 9
  current=$(cat "$dir/user" 2>/dev/null)
  if [ -n "$current" ] && [ "$current" != "$user" ] && [ -d "/proc/$current" ]; then
    blocked "process $current is using the guest"
  fi
}

has_disk() {
  for fd in "/proc/$1/fd"/*; do
    [ ! "$fd" -ef "$dir/disk.qcow2" ] || return 0
  done
  return 1
}

qemu_pid() {
  pid=$(cat "$dir/qemu.pid" 2>/dev/null) || return 1
  case $pid in '' | *[!0-9]*) return 1 ;; esac
  tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null | grep -q qemu-system || return 1
  has_disk "$pid" || return 1
  echo "$pid"
}

guest() {
  ssh -F "$dir/ssh_config" -o BatchMode=yes -o ConnectTimeout=5 axvm "$@" 9>&-
}

answers() {
  guest true </dev/null >/dev/null 2>&1
}

stop_qemu() {
  kill "$1" 2>/dev/null
  for _ in $(seq 1 $((stop_seconds * 2))); do
    kill -0 "$1" 2>/dev/null || return 0
    sleep 0.5
  done
  return 1
}

give_up() {
  trap '' HUP INT TERM
  why=$1
  if [ "$started" = true ] && pid=$(qemu_pid) && ! stop_qemu "$pid"; then
    why="$why; QEMU, process $pid, did not exit within $stop_seconds seconds"
  fi
  blocked "$why"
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
  lock
  started=false
  trap 'give_up "a signal ended the start"' HUP INT TERM
  if ! qemu_pid >/dev/null; then
    started=true
    out=$(
      cd "$dir" && qemu-system-x86_64 -enable-kvm -cpu host -m 4096 -smp 4 -display none \
        -serial file:console.log -drive file=disk.qcow2,if=virtio \
        -drive file=seed.iso,media=cdrom \
        -netdev user,id=n0,hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=udp:127.0.0.1:10193-:10093 \
        -device virtio-net-pci,netdev=n0 -daemonize -pidfile qemu.pid 2>&1 9>&-
    ) || blocked "QEMU did not start: $out"
  fi
  deadline=$(($(date +%s) + boot_seconds))
  until answers; do
    if [ "$(date +%s)" -ge "$deadline" ]; then
      give_up "the guest did not answer ssh within $boot_seconds seconds"
    fi
    sleep 1
  done
  up=false
  if ! guest 'ip link show ax0' </dev/null >/dev/null 2>&1; then
    out=$(guest 'sudo sh /home/ham/guest/up.sh' </dev/null 2>&1) ||
      give_up "the guest's up.sh failed: $out"
    up=true
  fi
  if [ -n "$user" ]; then
    [ -d "/proc/$user" ] || give_up "process $user, which the guest is for, has gone"
    echo "$user" >"$dir/user"
  fi
  trap - HUP INT TERM
  jq -nc --arg dir "$dir" --argjson started "$started" --argjson up "$up" \
    '{dir: $dir, started: $started, up: $up, blocked: false}'
}

stop() {
  lock
  stopped=false
  if pid=$(qemu_pid); then
    if ! stop_qemu "$pid"; then
      jq -nc --arg dir "$dir" --argjson pid "$pid" --arg seconds "$stop_seconds" \
        '{dir: $dir, stopped: false, pid: $pid,
          error: "QEMU, process \($pid), did not exit within \($seconds) seconds"}'
      exit 1
    fi
    stopped=true
  else
    pid=
  fi
  rm -f "$dir/user"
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
