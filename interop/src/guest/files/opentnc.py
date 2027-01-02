# SPDX-License-Identifier: ISC
import fcntl
import os
import re
import select
import signal
import socket
import subprocess
import sys
import threading
import time
import tty

CONSOLE_PORT = int(sys.argv[1])
DIRECTORY = sys.argv[2]
OPENTNC = sys.argv[3:]

SAMPLE_RATE = 38400
SAMPLES_IN_10_MS = SAMPLE_RATE // 100
OCTETS_IN_10_MS = 2 * SAMPLES_IN_10_MS
OCTETS_IN_HAND = 10 * OCTETS_IN_10_MS
SMALLEST_PIPE = 4096
SOUND = [
    "--device=plughw:Loopback,1,0",
    "--file-type=raw",
    "--channels=1",
    f"--rate={SAMPLE_RATE}",
    "--period-time=10000",
    "--buffer-time=40000",
    "--quiet",
]


def path(name):
    return os.path.join(DIRECTORY, name)


def pipe(name):
    os.mkfifo(path(name))
    descriptor = os.open(path(name), os.O_RDWR | os.O_NONBLOCK)
    fcntl.fcntl(descriptor, fcntl.F_SETPIPE_SZ, SMALLEST_PIPE)
    return descriptor


def play(transmitted):
    player = subprocess.Popen(["aplay", "--format=S16_LE", *SOUND], stdin=subprocess.PIPE, bufsize=0)
    fcntl.fcntl(player.stdin, fcntl.F_SETPIPE_SZ, SMALLEST_PIPE)
    waiting = b""
    playing = False
    while True:
        try:
            samples = os.read(transmitted, OCTETS_IN_HAND - len(waiting))
        except BlockingIOError:
            samples = b""
        waiting += samples
        ended = not samples
        playing = bool(waiting) and (playing or ended or len(waiting) == OCTETS_IN_HAND)
        if playing:
            now, waiting = waiting[:OCTETS_IN_10_MS], waiting[OCTETS_IN_10_MS:]
        else:
            now = b""
        player.stdin.write(now.ljust(OCTETS_IN_10_MS, b"\0"))


def terminal(log):
    while True:
        with open(log, "rb") as printed:
            named = re.search(rb"uart_1 connected to pseudotty: (\S+)", printed.read())
        if named:
            descriptor = os.open(named[1], os.O_RDWR | os.O_NOCTTY)
            tty.setraw(descriptor)
            return descriptor
        time.sleep(0.1)


def serve(listener, console):
    while True:
        client, _ = listener.accept()
        while True:
            ready, _, _ = select.select([client, console], [], [])
            if console in ready:
                client.sendall(os.read(console, 4096))
            if client in ready:
                typed = client.recv(4096)
                if not typed:
                    break
                os.write(console, typed)
        client.close()


def stop(signal_number, _frame):
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    os.killpg(0, signal.SIGTERM)
    sys.exit(128 + signal_number)


os.setpgid(0, 0)
signal.signal(signal.SIGTERM, stop)
os.makedirs(DIRECTORY)
received = pipe("received")
transmitted = pipe("transmitted")
threading.Thread(target=play, args=[transmitted], daemon=True).start()
with open(path("received"), "wb") as samples:
    recorder = subprocess.Popen(["arecord", "--format=U16_LE", *SOUND], stdout=samples)
with open(path("log"), "wb") as log:
    environment = os.environ | {"AUDIOIN": path("received"), "AUDIOOUT": path("transmitted")}
    opentnc = subprocess.Popen(OPENTNC, env=environment, stdout=log, stderr=log)
with socket.create_server(("127.0.0.1", CONSOLE_PORT)) as listener:
    serve(listener, terminal(path("log")))
