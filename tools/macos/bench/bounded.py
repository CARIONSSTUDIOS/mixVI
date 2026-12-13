#!/usr/bin/env python3
"""Runs one game process under a time bound and samples the Mac meanwhile.

    python3 tools/macos/bench/bounded.py --seconds 600 --samples RUN/samples.tsv \\
        [--status RUN/status.txt] [--game-log RUN/game.log] -- play-main-mac.sh ...

The command is started in its own session, so the bound can end the whole tree
(the launcher, Wine and the title) with one signal. At `--seconds` it is sent
SIGTERM, then SIGKILL after a grace period. Every 10 s `vm.swapusage` and
`memory_pressure -Q` are recorded, plus the game's resident size. It prints
`elapsed=… status=… bounded=…` on stderr and (with `--status`) writes the same to
a file, which the caller puts in the run's log header.

A run that ends by itself before the bound is reported as `exited:<code>`.
With a game log, the runner marks a fatal Metal error as `gpu-fault:<code>`
and an unhandled Windows exception as `title-crash:<code>`, even if the
launcher exits successfully. The time bound reports `prewarm-timeout:<code>`
when the Game Mode launcher began preparation and still has not finished it.
It reports `startup-timeout:<code>` when the app spawned Wine and its logs
are empty or contain only known setup messages before title initialization.
"""

import argparse
import os
import re
import signal
import subprocess
import sys
import threading
import time


RUN_FAULT = re.compile(
    rb"^(?:(?P<gpu>mix_metal:[^\n]*command buffer[^\n]*failed:(?: code 8,|[^\n]*(?:"
    rb"kIOGPUCommandBufferCallbackError(?:Hang|SubmissionsIgnored|OutOfMemory|PageFault)"
    rb"|MTLCommandBufferErrorOutOfMemory)))"
    rb"|(?P<title>Mix: unhandled exception 0x[0-9a-fA-F]{8}\b"
    rb"|wine: Unhandled (?:page fault|exception)\b))",
    re.MULTILINE,
)
LAUNCH_EVENT = re.compile(
    rb"^(?:mixVI logs at (?P<log_dir>/[^\n]+)"
    rb"|mixVI launcher: (?P<stage>starting prewarm|prewarm passed|Wine started))$",
    re.MULTILINE,
)
STARTUP_OUTPUT = re.compile(
    rb"^(?:msync: (?:bootstrapped mach port on wine-|up and running\.)"
    rb"|\S+ +INFO mix_hle::modules::(?:"
    rb"fidelityfx: no FidelityFX folder \(MIX_FIDELITYFX_DIR\):"
    rb"|gameinput: input: the key layout and the mouse \(\[input\] in mix\.toml\)))"
)


def wine_logs_have_only_bootstrap(log_dir):
    try:
        for name in ("game.log", "stdout.log"):
            with open(os.path.join(log_dir, name), "rb") as output:
                for line in output:
                    if line.strip() and not STARTUP_OUTPUT.match(line):
                        return False
        return True
    except OSError:
        return False


def wait_for_run(child, deadline, log):
    """Return the exit code or the reason the runner needs to stop the game."""
    if log is None:
        try:
            return child.wait(timeout=max(0, deadline - time.monotonic())), "exited"
        except subprocess.TimeoutExpired:
            return None, "bounded"

    pending = b""
    log_dir = None
    prewarming = False
    wine_started = False
    while True:
        code = child.poll()
        data = pending + log.read()
        # Wait for a whole line before testing its prefix. At exit, inspect
        # the final line even if the process omitted its newline.
        end = len(data) if code is not None else data.rfind(b"\n") + 1
        match = RUN_FAULT.search(data, 0, end)
        if match is not None:
            if match.lastgroup == "gpu":
                return code, "gpu-fault"
            if code is None:
                # Give the unhandled exception handler time to write its stack.
                try:
                    code = child.wait(timeout=1.0)
                except subprocess.TimeoutExpired:
                    pass
            return code, "title-crash"
        if code is not None:
            return code, "exited"
        for event in LAUNCH_EVENT.finditer(data, 0, end):
            if event["log_dir"] is not None:
                log_dir = os.fsdecode(event["log_dir"])
            else:
                prewarming = event["stage"] == b"starting prewarm"
                wine_started = event["stage"] == b"Wine started"
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            if prewarming:
                return None, "prewarm-timeout"
            if wine_started and log_dir is not None and wine_logs_have_only_bootstrap(log_dir):
                return None, "startup-timeout"
            return None, "bounded"
        pending = data[end:]
        time.sleep(min(0.25, remaining))


def wired_mib(output):
    """System wired memory. The Mach page size can differ from Wine's."""
    size = re.search(r"page size of (\d+) bytes", output)
    pages = re.search(r"Pages wired down:\s*(\d+)", output)
    if not size or not pages or int(size[1]) == 0:
        return None
    return int(size[1]) * int(pages[1]) / (1 << 20)


def sample_wired(path, stop):
    # Keep memory queries off the present thread and independent of the
    # slower swap / memory_pressure sampler.
    with open(path, "w", buffering=1) as out:
        out.write("unix_s\twired_mib\n")
        while not stop.is_set():
            try:
                raw = subprocess.check_output(
                    ["/usr/bin/vm_stat"], text=True, timeout=1, stderr=subprocess.DEVNULL
                )
            except (OSError, subprocess.SubprocessError):
                raw = ""
            value = wired_mib(raw)
            if value is not None:
                out.write(f"{time.time():.6f}\t{value:.3f}\n")
            stop.wait(1)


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
    parser.add_argument("--game-log", "--metal-log", help="stop when this log reports a fatal error")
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

    log = open(args.game_log, "rb") if args.game_log else None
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
    if os.environ.get("MIX_PLAYBOOK_BENCH") == "1":
        path = os.path.join(os.path.dirname(os.path.abspath(args.samples)), "wired.tsv")
        threading.Thread(target=sample_wired, args=(path, stop), daemon=True).start()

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
    bounded = reason in {"bounded", "prewarm-timeout", "startup-timeout"}
    summary = f"elapsed={elapsed:.1f} status={status_text} bounded={int(bounded)}"
    print(summary, file=sys.stderr)
    if args.status:
        with open(args.status, "w") as out:
            out.write(summary + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
