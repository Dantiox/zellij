#!/usr/bin/env python3
"""Opt-in R4 desktop test. Only disposable Zellij sessions and synthetic text.

Run on Linux from an existing Wayland session. No installation or system
configuration is changed. The paused process is the exact child we launched.
This measures observed RSS (shared pages may be counted twice), CLI-to-shell
latency and lifetime, not the internal queued-byte counters or presentation.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shlex
import signal
import statistics
import subprocess
import tempfile
import threading
import time


def wait_for(predicate, seconds, description):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.02)
    raise RuntimeError(f"Timed out: {description}")


def percentile(values, fraction):
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, int(len(ordered) * fraction + 0.999999) - 1))
    return round(ordered[index], 3)


def summary(values):
    return {"samples": len(values), "p50_ms": round(statistics.median(values), 3),
            "p95_ms": percentile(values, .95), "max_ms": round(max(values), 3)}


def rss_kib(pid):
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1])
    except (FileNotFoundError, ProcessLookupError, PermissionError):
        pass
    return 0


def socket_pids(root):
    # Only match listening sockets under this freshly created private tree.
    output = subprocess.run(["ss", "-xlpnH"], check=True, text=True,
                            stdout=subprocess.PIPE, timeout=3).stdout
    pids = set()
    for line in output.splitlines():
        if str(root / "sock") + "/" in line and "/.desk/" not in line:
            pids.update(int(n) for n in re.findall(r"pid=(\d+)", line))
    return pids


def run(binary, display, duration, hz):
    with tempfile.TemporaryDirectory(prefix="zr4-") as temporary:
        root = Path(temporary)
        for directory in ("run", "cache", "config/zellij", "sock", "data"):
            (root / directory).mkdir(parents=True, mode=0o700)
        (root / "config/zellij/config.kdl").write_text(
            'show_startup_tips false\nshow_release_notes false\n'
            'default_shell "/bin/sh"\ndefault_layout "compact"\n')
        env = {"HOME": str(root), "XDG_RUNTIME_DIR": str(root / "run"),
               "XDG_CONFIG_HOME": str(root / "config"), "XDG_CACHE_HOME": str(root / "cache"),
               "XDG_DATA_HOME": str(root / "data"), "ZELLIJ_SOCKET_DIR": str(root / "sock"),
               "PATH": "/usr/bin:/bin", "SHELL": "/bin/sh", "LANG": "C.UTF-8",
               "TERM": "xterm-256color", "WAYLAND_DISPLAY": str(display)}
        windows = {}
        servers = {}
        logs = []
        paused = False
        stop_sampling = threading.Event()
        peak = {}
        sampler = None

        def cli(*args, check=True):
            return subprocess.run([str(binary), *args], env=env, cwd=root,
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT, text=True, timeout=5, check=check)

        def start(name):
            old = socket_pids(root)
            log = (root / f"{name}.log").open("w")
            logs.append(log)
            proc = subprocess.Popen([str(binary), "terminal", "--create", "--standalone",
                                     "-T", f"R4 disposable {name}", name, "--", "/bin/sh"],
                                    env=env, cwd=root, stdin=subprocess.DEVNULL,
                                    stdout=log, stderr=log, start_new_session=True)
            windows[name] = proc
            def ready():
                if proc.poll() is not None:
                    raise RuntimeError(f"{name} window exited early")
                response = cli("-s", name, "action", "list-panes", "-a", check=False)
                new_pids = socket_pids(root) - old
                if response.returncode == 0 and "terminal_0" in response.stdout and len(new_pids) == 1:
                    return next(iter(new_pids))
                return None
            servers[name] = wait_for(ready, 12, f"{name} session/window and listening server")

        def write(name, command):
            cli("-s", name, "action", "write-chars", "-p", "terminal_0", command)
            cli("-s", name, "action", "write", "-p", "terminal_0", "13")

        def probe(name, label):
            marker = root / label
            start_ns = time.monotonic_ns()
            write(name, f"printf %s {shlex.quote(label)} > {shlex.quote(str(marker))}")
            wait_for(lambda: marker.is_file() and marker.read_text() == label,
                     4, f"{name} shell probe {label}")
            return (time.monotonic_ns() - start_ns) / 1e6

        def sample():
            while not stop_sampling.is_set():
                values = {f"{n}_server": rss_kib(pid) for n, pid in servers.items()}
                values.update({f"{n}_window": rss_kib(p.pid) for n, p in windows.items()})
                values["sum"] = sum(values.values())
                for name, value in values.items():
                    peak[name] = max(peak.get(name, 0), value)
                stop_sampling.wait(.05)

        def cleanup():
            nonlocal paused
            if paused and windows.get("slow") and windows["slow"].poll() is None:
                windows["slow"].send_signal(signal.SIGCONT)
                paused = False
            for name in windows:
                try:
                    cli("kill-session", name, check=False)
                except (OSError, subprocess.TimeoutExpired):
                    pass
            for proc in windows.values():
                if proc.poll() is None:
                    proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=3)
            for log in logs:
                log.close()

        try:
            start("slow")
            start("healthy")
            discovered = cli("list-sessions").stdout
            if not all(name in discovered for name in windows):
                raise RuntimeError("Both disposable sessions must be discoverable")
            sampler = threading.Thread(target=sample, daemon=True)
            sampler.start()
            baseline = [probe("healthy", f"base-{n}") for n in range(5)]
            slow_before = probe("slow", "slow-before")
            # This produces at most 180*50 bytes per frame, controlled cadence,
            # no user content or network access. The final marker proves the PTY
            # producer was able to finish even while the GUI was stopped.
            frames = int(duration * hz)
            producer = root / "producer.py"
            producer.write_text(
                "import pathlib,sys,time\n"
                f"frames={frames}; hz={hz}\n"
                "start=time.monotonic()\n"
                "for n in range(frames):\n"
                "    row=bytes([65+n%26])*178+b'\\r\\n'\n"
                "    sys.stdout.buffer.write(b'\\x1b[H'+row*50); sys.stdout.buffer.flush()\n"
                "    time.sleep(max(0,start+(n+1)/hz-time.monotonic()))\n"
                "pathlib.Path(sys.argv[1]).write_text('done')\n")
            slow = windows["slow"]
            slow.send_signal(signal.SIGSTOP)
            paused = True
            wait_for(lambda: 'State:\tT' in Path(f"/proc/{slow.pid}/status").read_text(),
                     2, "slow consumer stopped")
            pause_start = time.monotonic()
            write("slow", f"python3 {shlex.quote(str(producer))} {shlex.quote(str(root / 'producer-done'))}")
            healthy = []
            for n in range(max(5, int(duration * 2))):
                healthy.append(probe("healthy", f"during-{n}"))
                time.sleep(max(0, pause_start + (n + 1) * duration / max(5, int(duration * 2)) - time.monotonic()))
            wait_for(lambda: (root / "producer-done").is_file(), 4, "bounded PTY workload completion")
            if slow.poll() is not None:
                raise RuntimeError("Stopped window exited unexpectedly")
            paused_seconds = time.monotonic() - pause_start
            slow.send_signal(signal.SIGCONT)
            paused = False
            recovered = probe("slow", "slow-recovered")
            survivor = probe("healthy", "healthy-after-resume")
            cleanup_start = time.monotonic()
            cli("kill-session", "slow")
            survivors = probe("healthy", "healthy-after-slow-exit")
            wait_for(lambda: servers["slow"] not in socket_pids(root)
                     and not Path(f"/proc/{servers['slow']}").exists(),
                     6, "slow server socket and process cleanup")
            cleanup_ms = (time.monotonic() - cleanup_start) * 1e3
            return {"frames_requested": frames, "requested_hz": hz,
                    "slow_consumer_paused_s": round(paused_seconds, 3),
                    "healthy_before": summary(baseline), "healthy_during": summary(healthy),
                    "slow_before_ms": round(slow_before, 3), "slow_after_resume_ms": round(recovered, 3),
                    "healthy_after_resume_ms": round(survivor, 3),
                    "healthy_after_slow_exit_ms": round(survivors, 3),
                    "slow_socket_and_process_cleanup_and_survivor_ms": round(cleanup_ms, 3),
                    "peak_rss_kib": peak, "producer_completed": True}
        finally:
            stop_sampling.set()
            if sampler is not None:
                sampler.join(timeout=1)
            cleanup()
            wait_for(lambda: not socket_pids(root)
                     and not any(Path(f"/proc/{pid}").exists() for pid in servers.values()),
                     6, "all disposable server sockets and processes removed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--duration", type=float, default=5.0)
    parser.add_argument("--hz", type=int, choices=(60, 120), default=60)
    parser.add_argument("--display", type=Path,
                        help="Absolute Wayland socket; defaults to current Wayland display")
    args = parser.parse_args()
    if not (1 <= args.duration <= 10):
        parser.error("--duration must be from 1 to 10 seconds")
    display = args.display
    if display is None:
        display = Path(os.environ["WAYLAND_DISPLAY"])
        if not display.is_absolute():
            display = Path(os.environ["XDG_RUNTIME_DIR"]) / display
    if not display.is_absolute() or not display.is_socket():
        parser.error("--display must point to a real Wayland socket")
    binary = args.binary.resolve(strict=True)
    print(json.dumps(run(binary, display, args.duration, args.hz), indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
