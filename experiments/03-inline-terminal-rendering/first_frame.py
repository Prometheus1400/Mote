#!/usr/bin/env python3
"""Measure time from spawn to the first editable terminal frame.

Forks the target binary under a fresh pty (100x30 by default), answers
cursor-position queries (ESC[6n -> ESC[1;1R) the way a real terminal
would, and timestamps the first editable composer frame (thin U+258F
caret followed by the placeholder) in the output stream. It then types a sentinel, verifies the sentinel is
echoed, clears the draft with Ctrl-C, and quits with a second Ctrl-C.
No model, prompt submission, or network is involved: whatever binary
is passed runs in a throwaway HOME/cwd under the pty.

Two measurement details matter. Ratatui-style diff drawing emits typed
characters separately, often with escape sequences between them, so
the sentinel echo is detected on an ANSI-stripped view of the output
(the default sentinel is a single character, `Z`, for the same
reason). And the child is always drained to pty EOF before waitpid:
reaping first can wedge against the child's tty teardown on macOS.

Usage:
    first_frame.py [--timeout SECONDS] [--width COLS] [--height ROWS]
                   [--sentinel TEXT] [--trace PATH] BINARY [ARGS...]

Exit status is 0 only when the marker appeared, the sentinel was
echoed, and the child exited after the second Ctrl-C without being
killed. On failure the raw output trace is written and its path
printed. Devise for the exit evidence in
docs/implementation/terminal-and-controls.md; the supervisor runs it
and records the results in the docs.
"""

import argparse
import errno
import os
import pty
import re
import select
import signal
import sys
import tempfile
import termios
import time

CURSOR = "▏"
MARKER = CURSOR.encode("utf-8")
# The borderless composer puts the caret at the start of a one-space inset
# row and may draw the placeholder right after it (with or without a gap).
PLACEHOLDER = "Write a message…"
CLEARED_TEXT = f" {CURSOR} {PLACEHOLDER}"
CLEARED_PLACEHOLDER_RE = re.compile(
    re.escape(CURSOR) + r" ?" + re.escape(PLACEHOLDER))
CPR_QUERY = b"\x1b[6n"
CPR_RESPONSE = b"\x1b[1;1R"
CTRL_C = b"\x03"
READ_SLICE = 0.05
ANSI_RE = re.compile(
    r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-_]"
)
# Interactive starts without routine provider/session startup banners.
# Diagnostics (warnings, setup faults, command diagnostics) are still kept.
ROUTINE_BANNER_RE = re.compile(
    r"mote: (?:offline scripted model\b|provider\b|session\b)")


def routine_banner_lines(stripped_text):
    """Return any routine provider/session startup banner prefixes shown."""
    return [match.group(0) for match in ROUTINE_BANNER_RE.finditer(stripped_text)]


def set_winsize_child(rows, cols):
    """Size the child's controlling terminal (child side only)."""
    if hasattr(termios, "tcsetwinsize"):
        termios.tcsetwinsize(0, (rows, cols))
        return
    import fcntl
    import struct

    fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def stripped(raw):
    """Decoded output with ANSI escape sequences removed."""
    return ANSI_RE.sub("", raw.decode("utf-8", errors="replace"))


class Probe:
    def __init__(self, master):
        self.master = master
        self.buffer = bytearray()
        self.cpr_answered = 0
        self.eof = False

    def pump(self, timeout):
        """Read available output for up to `timeout` seconds."""
        timeout = max(0.0, timeout)
        if self.eof:
            time.sleep(min(timeout, READ_SLICE))
            return False
        try:
            ready, _, _ = select.select(
                [self.master], [], [], min(timeout, READ_SLICE))
        except (OSError, ValueError):
            self.eof = True
            return False
        if not ready:
            return False
        try:
            chunk = os.read(self.master, 65536)
        except OSError as exc:
            if exc.errno in (errno.EIO, errno.EBADF):
                self.eof = True
                return False
            raise
        if not chunk:  # macOS: EOF on a pty slave reads b''.
            self.eof = True
            return False
        self.buffer.extend(chunk)
        queries = bytes(self.buffer).count(CPR_QUERY)
        while self.cpr_answered < queries:
            os.write(self.master, CPR_RESPONSE)
            self.cpr_answered += 1
        return True

    def wait_for(self, needle, timeout, start=0):
        end = time.monotonic() + timeout
        while True:
            if needle in self.buffer[start:]:
                return True
            remaining = end - time.monotonic()
            if remaining <= 0:
                return False
            self.pump(remaining)

    def wait_for_stripped(self, text, timeout, start=0):
        end = time.monotonic() + timeout
        while True:
            if text in stripped(bytes(self.buffer[start:])):
                return True
            remaining = end - time.monotonic()
            if remaining <= 0:
                return False
            self.pump(remaining)

    def wait_for_cleared(self, timeout, start=0):
        end = time.monotonic() + timeout
        while True:
            text = stripped(bytes(self.buffer[start:]))
            if CLEARED_PLACEHOLDER_RE.search(text):
                return True
            remaining = end - time.monotonic()
            if remaining <= 0:
                return False
            self.pump(remaining)

    def wait_eof(self, timeout):
        end = time.monotonic() + timeout
        while not self.eof:
            remaining = end - time.monotonic()
            if remaining <= 0:
                break
            self.pump(remaining)
        return self.eof


def reap(pid, timeout):
    """waitpid with a bound; None on timeout, 0 if already reaped."""
    end = time.monotonic() + timeout
    while True:
        try:
            done, status = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            return 0
        if done == pid:
            return status
        if time.monotonic() >= end:
            return None
        time.sleep(0.02)


def kill_and_reap(pid, probe):
    """SIGTERM, then SIGKILL (with SIGCONT in case the child stopped
    on tty I/O), draining to pty EOF between steps. Bounded: returns
    False rather than blocking forever in waitpid if the child still
    has not been reaped after the final grace period."""
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.kill(pid, sig)
            os.kill(pid, signal.SIGCONT)
        except ProcessLookupError:
            return True
        probe.wait_eof(1.0)
        if reap(pid, 2.0) is not None:
            return True
    end = time.monotonic() + 5.0
    while time.monotonic() < end:
        try:
            os.kill(pid, signal.SIGCONT)
        except ProcessLookupError:
            pass
        if reap(pid, 0.2) is not None:
            return True
    return False


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--timeout", type=float, default=15.0,
                        help="marker budget in seconds (default 15)")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=30)
    parser.add_argument("--sentinel", default="Z",
                        help="text typed after the marker (default Z)")
    parser.add_argument("--trace", default=None,
                        help="raw trace path (default: $TMPDIR/mote-first-frame-trace.bin)")
    parser.add_argument("binary", help="absolute path to the binary to run")
    parser.add_argument("args", nargs=argparse.REMAINDER,
                        help="arguments for the binary (after --)")
    opts = parser.parse_args(argv)
    child_args = opts.args[1:] if opts.args[:1] == ["--"] else opts.args
    binary = os.path.abspath(opts.binary)
    if not os.path.isfile(binary) or not os.access(binary, os.X_OK):
        print(f"error: binary not executable: {binary}", file=sys.stderr)
        return 2
    sentinel = opts.sentinel.encode("utf-8")
    trace_path = opts.trace or os.path.join(
        tempfile.gettempdir(), "mote-first-frame-trace.bin")

    failures = []
    status = None
    killed = False
    with tempfile.TemporaryDirectory(prefix="mote-first-frame-") as tmp:
        home = os.path.join(tmp, "home")
        work = os.path.join(tmp, "work")
        xdg_config = os.path.join(tmp, "xdg-config")
        xdg_data = os.path.join(tmp, "xdg-data")
        xdg_cache = os.path.join(tmp, "xdg-cache")
        for path in (home, work, xdg_config, xdg_data, xdg_cache):
            os.makedirs(path)
        env = dict(os.environ)
        env["HOME"] = home
        env["XDG_CONFIG_HOME"] = xdg_config
        env["XDG_DATA_HOME"] = xdg_data
        env["XDG_CACHE_HOME"] = xdg_cache
        env.setdefault("TERM", "xterm-256color")

        t0 = time.monotonic()
        pid, master = pty.fork()
        if pid == 0:
            # Child: controlling terminal is the pty slave on stdin.
            # The window size is set here only; sizing the master
            # from the parent races the child's own setup.
            try:
                set_winsize_child(opts.height, opts.width)
                os.chdir(work)
                os.execve(binary, [binary, *child_args], env)
            except BaseException:
                os._exit(127)
        probe = Probe(master)
        t_first_marker = None
        t_sentinel_echo = None
        try:
            if probe.wait_for(MARKER, opts.timeout):
                t_first_marker = time.monotonic()
                # Buffer bytes only arrive from the child, so the
                # sentinel appearing (ANSI-stripped) in output
                # produced after typing is its echo/redraw.
                echo_from = len(probe.buffer)
                os.write(master, sentinel)
                if probe.wait_for_stripped(opts.sentinel, 5.0, echo_from):
                    t_sentinel_echo = time.monotonic()
            else:
                failures.append("editable marker never appeared")

            if t_first_marker is not None:
                if t_sentinel_echo is None:
                    failures.append("typed sentinel was not echoed")
                # First Ctrl-C clears the draft: drain until the
                # cleared composer row (cursor + placeholder) appears.
                cleared_from = len(probe.buffer)
                os.write(master, CTRL_C)
                probe.wait_for_cleared(3.0, cleared_from)
                # Second Ctrl-C quits. Drain to pty EOF before
                # waitpid so the child's tty teardown completes.
                if not probe.eof:
                    os.write(master, CTRL_C)
                probe.wait_eof(5.0)
                status = reap(pid, 3.0)
                if status is None:
                    failures.append("child did not exit after second Ctrl-C")
                    killed = True
                    kill_and_reap(pid, probe)
                    status = reap(pid, 0.5)
            else:
                killed = True
                kill_and_reap(pid, probe)
        finally:
            if status is None:
                try:
                    done, status = os.waitpid(pid, os.WNOHANG)
                    if done == 0:
                        kill_and_reap(pid, probe)
                except ChildProcessError:
                    pass
            try:
                os.close(master)
            except OSError:
                pass
        banners = routine_banner_lines(stripped(bytes(probe.buffer)))
        if banners:
            failures.append(
                "routine startup banner visible: " + ", ".join(banners))
        if failures:
            with open(trace_path, "wb") as fh:
                fh.write(bytes(probe.buffer))
            print(f"trace: {trace_path} ({len(probe.buffer)} bytes)")

    def ms(t):
        return "n/a" if t is None else f"{(t - t0) * 1000:.1f}"

    print(f"binary: {binary} {' '.join(child_args)}".rstrip())
    print(f"size: {opts.width}x{opts.height}")
    print(f"spawn_to_first_editable_marker_ms: {ms(t_first_marker)}")
    print(f"marker_to_sentinel_echo_ms: "
          f"{'n/a' if t_sentinel_echo is None or t_first_marker is None else f'{(t_sentinel_echo - t_first_marker) * 1000:.1f}'}")
    print(f"sentinel_echoed: {t_sentinel_echo is not None}")
    print(f"child_killed: {killed}")
    print(f"exit_status: {status}")
    for failure in failures:
        print(f"failure: {failure}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
