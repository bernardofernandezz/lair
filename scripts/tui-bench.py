#!/usr/bin/env python3
"""Measures the lair TUI in a pseudo-terminal: time to first frame, keystroke-to-frame latency, idle CPU
and memory. Linux only (reads /proc). Python stdlib only.

    scripts/tui-bench.py target/release/lair [models-dir]

A frame is what the TUI writes between its synchronized-update markers, so latency is measured from a
key press to the end of the frame that shows it. The model is warmed up on CPU (--gpu-layers 0) before
idle is measured, so the idle numbers include a loaded model.
"""

import fcntl
import os
import pty
import re
import select
import shutil
import signal
import statistics
import struct
import sys
import tempfile
import termios
import time

ROWS, COLS = 40, 120
FRAME_END = b"\x1b[?2026l"
KEYS = 50
IDLE_SECONDS = 3.0
WARM_TIMEOUT = 180.0


def cpu_ticks(pid):
    # Fields after the parenthesized command name; utime and stime are the 14th and 15th overall.
    stat = open(f"/proc/{pid}/stat").read()
    fields = stat[stat.rindex(")") + 2 :].split()
    return int(fields[11]) + int(fields[12])


def rss_mb(pid):
    for line in open(f"/proc/{pid}/status"):
        if line.startswith("VmRSS:"):
            return int(line.split()[1]) / 1024
    return 0.0


class Tui:
    def __init__(self, argv):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
            os.execvpe(argv[0], argv, {**os.environ, "TERM": "xterm-256color", "COLUMNS": str(COLS), "LINES": str(ROWS)})
        self.out = b""

    def read(self, timeout):
        """Reads what arrives within `timeout` seconds; answers terminal queries so startup never waits."""
        ready, _, _ = select.select([self.fd], [], [], max(timeout, 0))
        if not ready:
            return b""
        try:
            chunk = os.read(self.fd, 65536)
        except OSError:
            raise SystemExit("lair exited:\n" + strip(self.out)[-2000:])
        if b"\x1b[6n" in chunk:
            os.write(self.fd, b"\x1b[1;1R")
        if b"\x1b[c" in chunk:
            os.write(self.fd, b"\x1b[?62c")
        self.out += chunk
        return chunk

    def until(self, pattern, timeout, start=None):
        """Seconds until `pattern` appears in output after offset `start`, or None at the timeout."""
        start = len(self.out) if start is None else start
        t0 = time.monotonic()
        while pattern not in self.out[start:]:
            left = timeout - (time.monotonic() - t0)
            if left <= 0:
                return None
            self.read(left)
        return time.monotonic() - t0

    def drain(self, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.read(end - time.monotonic())

    def close(self):
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.kill(self.pid, sig)
            except ProcessLookupError:
                break
            for _ in range(20):
                if os.waitpid(self.pid, os.WNOHANG)[0]:
                    return
                time.sleep(0.05)


def strip(raw):
    return re.sub(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[()][0-9A-B]", "", raw.decode("utf-8", "replace"))


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    binary = os.path.abspath(sys.argv[1])
    models = sys.argv[2] if len(sys.argv) > 2 else os.path.expanduser("~/.local/share/lair/models")
    data = tempfile.mkdtemp(prefix="lair-tui-bench-")
    tui = None
    try:
        t0 = time.monotonic()
        tui = Tui([binary, "--data", data, "tui", "-m", models, "--gpu-layers", "0"])
        if tui.until(FRAME_END, 30, start=0) is None:
            raise SystemExit("no frame within 30 s:\n" + strip(tui.out)[-2000:])
        first_frame = time.monotonic() - t0
        rss_start = rss_mb(tui.pid)

        # Typing while the model loads would measure the load, not the UI: wait for the warm-up toast.
        warm = tui.until(b"loaded", WARM_TIMEOUT, start=0)
        tui.drain(4.0)  # the toast animates for 3 s after the load

        latencies = []
        for i in range(KEYS):
            start = len(tui.out)
            key = bytes([ord("a") + i % 26])
            sent = time.monotonic()
            os.write(tui.fd, key)
            took = tui.until(FRAME_END, 2.0, start=start)
            if took is not None:
                latencies.append((time.monotonic() - sent) * 1000)
            tui.drain(0.03)

        # Clear the composer so idle is the plain screen.
        os.write(tui.fd, b"\x7f" * KEYS)
        tui.drain(1.0)
        frames_before = tui.out.count(FRAME_END)
        ticks0, w0 = cpu_ticks(tui.pid), time.monotonic()
        tui.drain(IDLE_SECONDS)
        ticks1, w1 = cpu_ticks(tui.pid), time.monotonic()
        idle_frames = tui.out.count(FRAME_END) - frames_before
        idle_cpu = (ticks1 - ticks0) / os.sysconf("SC_CLK_TCK") / (w1 - w0) * 100
        rss_idle = rss_mb(tui.pid)

        latencies.sort()
        p95 = latencies[min(len(latencies) - 1, int(len(latencies) * 0.95))] if latencies else float("nan")
        print(f"binary               {binary}")
        print(f"terminal             {COLS}x{ROWS} xterm-256color")
        print(f"first frame          {first_frame * 1000:.0f} ms")
        print(f"model warm-up        {'%.1f s' % warm if warm is not None else 'not seen'}")
        print(f"keystroke -> frame   median {statistics.median(latencies):.1f} ms, p95 {p95:.1f} ms ({len(latencies)}/{KEYS} keys)")
        print(f"idle CPU             {idle_cpu:.1f} % over {w1 - w0:.1f} s ({idle_frames} frames drawn)")
        print(f"RSS                  {rss_start:.0f} MB at first frame, {rss_idle:.0f} MB idle with the model loaded")
    finally:
        if tui:
            tui.close()
        shutil.rmtree(data, ignore_errors=True)


if __name__ == "__main__":
    main()
