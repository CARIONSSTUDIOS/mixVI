#!/usr/bin/env python3
"""Runs one game process under a time bound and samples the Mac meanwhile.

    python3 tools/macos/bench/bounded.py --seconds 600 --samples RUN/samples.tsv \\
        [--status RUN/status.txt] -- /usr/bin/lockf -k ... play-main-mac.sh ...

The command is started in its own session, so the bound can end the whole tree
(the launcher, Wine and the title) with one signal. At `--seconds` it is sent
SIGTERM, then SIGKILL after a grace period. Every 10 s `vm.swapusage` and
`memory_pressure -Q` are recorded, plus the game's resident size. It prints
`elapsed=… status=… bounded=…` on stderr and (with `--status`) writes the same to
a file, which the caller puts in the run's log header.

A run that ends by itself before the bound is reported as `exited:<code>`; that is
the case worth reading closely, since the bound did not cause it.
An optional Metal log lets the runner stop on a GPU hang, rejected submissions,
or a Metal out-of-memory error. These runs are marked `gpu-fault:<code>`.
"""

import argparse
import os
import re
import signal
import subprocess
import sys
import threading
import time


METAL_FAULT = re.compile(
    rb"^mix_metal:[^\n]*command buffer[^\n]*failed:(?: code 8,|[^\n]*(?:"
    rb"kIOGPUCommandBufferCallbackError(?:Hang|SubmissionsIgnored|OutOfMemory)"
    rb"|MTLCommandBufferErrorOutOfMemory))",
    re.MULTILINE,
)


def wait_for_run(child, deadline, log):
    """Return the exit code or the reason the runner needs to stop the game."""
    if log is None:
        try:
            return child.wait(timeout=max(0, deadline - time.monotonic())), "exited"
        except subprocess.TimeoutExpired:
            return None, "bounded"

    tail = b""
    while True:
        code = child.poll()
        data = tail + log.read()
        if METAL_FAULT.search(data):
            return code, "gpu-fault"
        if code is not None:
            return code, "exited"
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return None, "bounded"
        tail = data[-512:]
        time.sleep(min(0.25, remaining))


def sample():
    """One line of the Mac's state, as the files sample it."""
    def run(command):
        try:
            return subprocess.run(
                command, capture_output=True, text=True, timeout=10
            ).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            return ""

    swap = run(["sysctl", "-n", "vm.swapusage"])
    pressure = run(["memory_pressure", "-Q"])
    free = "-"
    for word in pressure.split():
        if word.endswith("%"):
            free = word
            break
    return swap, free


def rss_mib(pattern):
    """The resident size of the largest process whose command line matches."""
    try:
        listing = subprocess.run(
            ["ps", "-Ao", "rss=,command="], capture_output=True, text=True, timeout=10
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return 0
    best = 0
    for line in listing.splitlines():
        size, _, command = line.strip().partition(" ")
        if pattern not in command:
            continue
        try:
            best = max(best, int(size) // 1024)
        except ValueError:
            continue
    return best


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--seconds", type=float, default=600.0)
    parser.add_argument("--every", type=float, default=10.0)
    parser.add_argument("--grace", type=float, default=20.0)
    parser.add_argument("--samples", required=True)
    parser.add_argument("--status", default=None)
    parser.add_argument("--metal-log", default=None, help="stop when this log reports a Metal fault")
    parser.add_argument("--match", default="game_scarlett_master", help="command line of the game, for its RSS")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        parser.error("no command")

    # The game runs in its own session, so a terminal's Ctrl-C reaches only
    # this script: turn every stop signal into an exception, so the `finally`
    # below ends the game's group instead of leaving it outside the lock.
    def stopped(signum, frame):
        raise KeyboardInterrupt(signum)

    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, stopped)

    log = open(args.metal_log, "rb") if args.metal_log else None
    if log is not None:
        log.seek(0, os.SEEK_END)
    started = time.monotonic()
    child = subprocess.Popen(
        command,
        start_new_session=True,
        stdin=subprocess.DEVNULL,
    )
    stop = threading.Event()

    def sampling():
        os.makedirs(os.path.dirname(os.path.abspath(args.samples)), exist_ok=True)
        with open(args.samples, "w") as samples:
            samples.write("elapsed_s\tutc\tswapusage\tmemory_free_pct\tgame_rss_mib\n")
            samples.flush()
            while not stop.is_set():
                swap, free = sample()
                utc = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
                samples.write(
                    f"{int(time.monotonic() - started)}\t{utc}\t{swap}\t{free}\t{rss_mib(args.match)}\n"
                )
                samples.flush()
                stop.wait(args.every)

    thread = threading.Thread(target=sampling, daemon=True)
    thread.start()

    try:
        status, reason = wait_for_run(child, started + args.seconds, log)
        if status is None:
            for sig, grace in ((signal.SIGTERM, args.grace), (signal.SIGKILL, 10.0)):
                try:
                    os.killpg(child.pid, sig)
                except ProcessLookupError:
                    pass
                try:
                    status = child.wait(timeout=grace)
                    break
                except subprocess.TimeoutExpired:
                    pass
        status_text = f"{reason}:{status if status is not None else 'killed'}"
    finally:
        if child.poll() is None:
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.wait()
        if log is not None:
            log.close()
    stop.set()
    elapsed = time.monotonic() - started
    summary = f"elapsed={elapsed:.1f} status={status_text} bounded={int(reason == 'bounded')}"
    print(summary, file=sys.stderr)
    if args.status:
        with open(args.status, "w") as out:
            out.write(summary + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
