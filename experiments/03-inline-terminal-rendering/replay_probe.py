#!/usr/bin/env python3
"""Probe clear-visible versus clear-and-purge scrollback replay policy.

Runs a deterministic offline ANSI fixture inside isolated terminal instances and
records visible and saved rows before and after clear / replay and resize.

No Mote source or network access is required.  The fixture models Mote's policy
choices (erase active screen only, or erase active screen plus saved lines, then
repaint a scripted transcript) so terminal-specific behavior can be compared
without depending on the implementation under test.

Usage:
  python3 -B experiments/03-inline-terminal-rendering/replay_probe.py run \
      --output /tmp/mote-replay-probe-result
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import secrets
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve()
TERM_COLS_DEFAULT = 80
TERM_ROWS = 30
PRE_LINES = 36
MESSAGE_COUNT = 7
WIDTHS = (80, 50, 57)
EXPECTED_TRANSCRIPT_MARKERS = ["HDR-00"] + [
    marker
    for i in range(MESSAGE_COUNT)
    for marker in (
        f"PAD-{i}-T",
        f"USR-{i}",
        f"PAD-{i}-B",
        f"AST-{i}-A",
        f"AST-{i}-B",
    )
]
EXPECTED_TRANSCRIPT_SET = set(EXPECTED_TRANSCRIPT_MARKERS)
MARKER_RE = re.compile(
    r"\[(PRE-\d{2}|HDR-00|PAD-\d-[TB]|USR-\d|AST-\d-[AB])\]"
)
SANDBOX_PROFILE = "(version 1)(allow default)(deny network-outbound)"
CLEAR_VISIBLE = b"\x1b[0m\x1b[2J\x1b[H"
PURGE_AND_CLEAR = b"\x1b[0m\x1b[2J\x1b[3J\x1b[H"
PATH_VALUE = "/opt/homebrew/bin:/usr/bin:/bin"


# ---------------------------------------------------------------------------
# Fixture subcommands (executed inside the terminal)


def _emit(raw_file, blob: bytes) -> None:
    sys.stdout.buffer.write(blob)
    sys.stdout.buffer.flush()
    raw_file.write(blob)
    raw_file.flush()


def _pre_blob() -> bytes:
    out = bytearray()
    for i in range(PRE_LINES):
        out.extend(f"[PRE-{i:02d}] PRELAUNCH SHELL LINE {i}\r\n".encode())
    return bytes(out)


def _transcript_blob(width: int) -> bytes:
    if width < 32:
        raise ValueError(f"unsupported fixture width {width}")
    rows: list[bytes] = []
    plain = lambda text: (
        f"\x1b[0m\x1b[38;5;252m{text}\x1b[0m\r\n".encode()
    )
    band = lambda text: (
        "\x1b[0m\x1b[48;5;236m\x1b[38;5;252m"
        + text
        + " " * (width - len(text))
        + "\x1b[0m\r\n"
    ).encode()
    rows.append(plain(f"[HDR-00] MOTE SCRIPTED TRANSCRIPT width={width}"))
    for i in range(MESSAGE_COUNT):
        rows.append(band(f"[PAD-{i}-T]"))
        rows.append(band(f"[USR-{i}] USER REQUEST {i}"))
        rows.append(band(f"[PAD-{i}-B]"))
        rows.append(plain(f"[AST-{i}-A] assistant reply line A for message {i}"))
        rows.append(
            plain(
                f"[AST-{i}-B] reply details /p/{i} https://x.io/{i}"
            )
        )
    return b"".join(rows)


def _atomic_write(path: Path, data: str) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(data)
    tmp.replace(path)


def fixture_pre(raw_path: Path) -> int:
    raw_path.parent.mkdir(parents=True, exist_ok=True)
    with open(raw_path, "ab", buffering=0) as raw_file:
        _emit(raw_file, _pre_blob())
    return 0


def fixture_app(raw_path: Path, commands_path: Path, ready_path: Path, ack_dir: Path) -> int:
    raw_path.parent.mkdir(parents=True, exist_ok=True)
    ack_dir.mkdir(parents=True, exist_ok=True)
    commands_path.write_text("")
    with open(raw_path, "ab", buffering=0) as raw_file:
        _atomic_write(ready_path, "ready\n")
        handled = 0
        deadline = time.monotonic() + 300
        while time.monotonic() < deadline:
            text = commands_path.read_text()
            lines = [line for line in text.splitlines() if line.strip()]
            if handled < len(lines):
                command = json.loads(lines[handled])
                handled += 1
                op = command["op"]
                if op == "draw":
                    _emit(raw_file, _transcript_blob(int(command["width"])))
                elif op == "replay":
                    policy = command["policy"]
                    if policy == "clear":
                        _emit(raw_file, CLEAR_VISIBLE)
                    elif policy == "purge":
                        _emit(raw_file, PURGE_AND_CLEAR)
                    else:
                        raise ValueError(f"unknown policy {policy!r}")
                    _emit(raw_file, _transcript_blob(int(command["width"])))
                elif op == "quit":
                    time.sleep(0.05)
                    _atomic_write(ack_dir / f"ack-{command['id']}", "ok\n")
                    return 0
                else:
                    raise ValueError(f"unknown op {op!r}")
                # Let the terminal process and settle before acknowledging.
                time.sleep(0.30)
                _atomic_write(ack_dir / f"ack-{command['id']}", "ok\n")
            else:
                time.sleep(0.02)
    return 1


# ---------------------------------------------------------------------------
# Process and terminal helpers


def run(argv: list[str], *, env: dict[str, str] | None = None,
        timeout: float = 15.0, check: bool = True) -> subprocess.CompletedProcess:
    result = subprocess.run(
        argv, env=env, capture_output=True, timeout=timeout, check=False
    )
    if check and result.returncode != 0:
        raise RuntimeError(
            f"command failed ({result.returncode}): {shlex.join(argv)}\n"
            f"stdout: {result.stdout.decode(errors='replace')}\n"
            f"stderr: {result.stderr.decode(errors='replace')}"
        )
    return result


def wait_until(predicate, description: str, timeout: float = 12.0):
    deadline = time.monotonic() + timeout
    last_error = None
    while time.monotonic() < deadline:
        try:
            value = predicate()
            if value:
                return value
        except Exception as exc:  # pragma: no cover - diagnostic path
            last_error = exc
        time.sleep(0.05)
    raise TimeoutError(f"timed out waiting for {description}: {last_error}")


def _launch_argv(case_dir: Path, cols: int, rows: int) -> list[str]:
    del cols, rows
    raw = case_dir / "raw.bin"
    commands = case_dir / "commands.jsonl"
    ready = case_dir / "READY"
    acks = case_dir / "acks"
    go = case_dir / "GO"
    shell_cmd = (
        f"set -e\n"
        f"while [ ! -f {shlex.quote(str(go))} ]; do /bin/sleep 0.02; done\n"
        f"{shlex.quote(sys.executable)} -B {shlex.quote(str(SCRIPT_PATH))} "
        f"fixture-pre --raw {shlex.quote(str(raw))}\n"
        f"exec {shlex.quote(sys.executable)} -B {shlex.quote(str(SCRIPT_PATH))} "
        f"fixture-app --raw {shlex.quote(str(raw))} "
        f"--commands {shlex.quote(str(commands))} "
        f"--ready {shlex.quote(str(ready))} "
        f"--acks {shlex.quote(str(acks))}\n"
    )
    return [
        "/usr/bin/env", "-i",
        f"HOME={case_dir / 'fixture-home'}",
        f"PATH={PATH_VALUE}",
        "TERM=xterm-256color",
        "LANG=en_US.UTF-8",
        "/usr/bin/sandbox-exec", "-p", SANDBOX_PROFILE,
        "/bin/sh", "-c", shell_cmd,
    ]


def _fixture_env(case_dir: Path) -> dict[str, str]:
    (case_dir / "fixture-home").mkdir(parents=True, exist_ok=True)
    (case_dir / "work").mkdir(parents=True, exist_ok=True)
    return {"HOME": str(case_dir / "fixture-home"), "PATH": PATH_VALUE}


def _write_stage_files(case_dir: Path, stage: str, *, active: bytes,
                       full: bytes, active_vt: bytes, full_vt: bytes,
                       size: tuple[int, int], extra: dict | None = None) -> None:
    (case_dir / f"{stage}.active.txt").write_bytes(active)
    (case_dir / f"{stage}.full.txt").write_bytes(full)
    (case_dir / f"{stage}.active.vt").write_bytes(active_vt)
    (case_dir / f"{stage}.full.vt").write_bytes(full_vt)
    meta = {"stage": stage, "columns": size[0], "rows": size[1]}
    if extra:
        meta.update(extra)
    _atomic_write(case_dir / f"{stage}.meta.json", json.dumps(meta, indent=2) + "\n")


class DriverBase:
    name = "base"
    rows_initial = TERM_ROWS

    def __init__(self, case_dir: Path, cols: int, rows: int):
        self.case_dir = case_dir
        self.cols = cols
        self.rows = rows
        self.start_cols = cols
        self.start_rows = rows
        self.command_log: list[str] = []
        self._command_id = 0

    def _log(self, argv: list[str]) -> None:
        self.command_log.append(shlex.join(argv))

    def start(self) -> None:
        raise NotImplementedError

    def initialise_geometry(self) -> None:
        """Hook for terminals that need extra panes before fixture starts."""
        return None

    def size(self) -> tuple[int, int]:
        raise NotImplementedError

    def resize(self, cols: int, rows: int) -> None:
        raise NotImplementedError

    def capture(self) -> tuple[bytes, bytes, bytes, bytes, tuple[int, int]]:
        raise NotImplementedError

    def close(self) -> None:
        raise NotImplementedError

    def send(self, command: dict) -> None:
        self._command_id += 1
        command = dict(command)
        command["id"] = self._command_id
        commands = self.case_dir / "commands.jsonl"
        with open(commands, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(command) + "\n")
        ack = self.case_dir / "acks" / f"ack-{self._command_id}"
        wait_until(lambda: ack.exists(), f"ack {self._command_id}")
        # Let any repaint bytes settle in capture buffers.
        time.sleep(0.12)


class TmuxDriver(DriverBase):
    name = "tmux"

    def __init__(self, case_dir: Path, cols: int, rows: int):
        super().__init__(case_dir, cols, rows)
        self.tmux = shutil.which("tmux") or "/opt/homebrew/bin/tmux"
        tmp_dir = case_dir / "tmux-tmp"
        tmp_dir.mkdir(parents=True, exist_ok=True)
        self.env = os.environ.copy()
        self.env["TMUX_TMPDIR"] = str(tmp_dir)
        self.socket = "p9-" + secrets.token_hex(4)
        self.session = "p9"

    def _tmux(self, args: list[str], *, check: bool = True) -> subprocess.CompletedProcess:
        argv = [self.tmux, "-L", self.socket, *args]
        self._log(argv)
        return run(argv, env=self.env, check=check)

    def start(self) -> None:
        config = self.case_dir / "tmux.conf"
        config.write_text(
            "set -g status off\n"
            "set -g remain-on-exit on\n"
            "set -g history-limit 10000\n"
            "set -g window-size manual\n"
            "set -g default-terminal xterm-256color\n"
        )
        launch = _launch_argv(self.case_dir, self.cols, self.rows)
        self._tmux([
            "-f", str(config), "new-session", "-d", "-s", self.session,
            "-x", str(self.cols), "-y", str(self.rows),
            "-c", str(self.case_dir / "work"), "--", *launch,
        ])
        self.initialise_geometry()

    def _parse_size(self, output: str) -> tuple[int, int]:
        match = re.search(r"(\d+)x(\d+)", output)
        if not match:
            raise ValueError(f"cannot parse tmux size {output!r}")
        return int(match.group(1)), int(match.group(2))

    def size(self) -> tuple[int, int]:
        result = self._tmux([
            "display-message", "-p", "-t", self.session,
            "#{pane_width}x#{pane_height}",
        ])
        return self._parse_size(result.stdout.decode())

    def resize(self, cols: int, rows: int) -> None:
        self._tmux([
            "resize-window", "-t", self.session,
            "-x", str(cols), "-y", str(rows),
        ])
        wait_until(lambda: self.size() == (cols, rows),
                   f"tmux resize to {cols}x{rows}")
        self.cols, self.rows = cols, rows
        time.sleep(0.2)

    def capture(self) -> tuple[bytes, bytes, bytes, bytes, tuple[int, int]]:
        size = self.size()
        active = self._tmux(["capture-pane", "-p", "-t", self.session]).stdout
        full = self._tmux(["capture-pane", "-p", "-S", "-", "-t", self.session]).stdout
        active_vt = self._tmux([
            "capture-pane", "-p", "-e", "-N", "-t", self.session,
        ]).stdout
        full_vt = self._tmux([
            "capture-pane", "-p", "-e", "-N", "-S", "-", "-t", self.session,
        ]).stdout
        return active, full, active_vt, full_vt, size

    def close(self) -> None:
        try:
            self._tmux(["kill-server"], check=False)
        except Exception:
            pass


class RexDriver(DriverBase):
    name = "rex"

    def __init__(self, case_dir: Path, cols: int, rows: int):
        super().__init__(case_dir, cols, rows)
        self.rex = shutil.which("rex") or "rex"
        self.session: str | None = None
        self.block: str | None = None
        self.label = f"p9-{secrets.token_hex(4)}"
        self.pane_env = _fixture_env(case_dir)
        self.pane_env.update({"TERM": "xterm-256color", "LANG": "en_US.UTF-8"})

    def _rex(self, args: list[str], *, check: bool = True,
             timeout: float = 15.0) -> subprocess.CompletedProcess:
        argv = [self.rex, *args]
        self._log(argv)
        return run(argv, timeout=timeout, check=check)

    def start(self) -> None:
        launch = _launch_argv(self.case_dir, self.cols, self.rows)
        result = self._rex([
            "new", self.label, "-c", str(self.case_dir),
            "--shell=none", "--json", "--", *launch,
        ])
        payload = json.loads(result.stdout.decode())
        self.session = payload["session_id"]
        self.block = payload["initial_windows"][0]["block_ids"][0]
        (self.case_dir / "rex-new.json").write_bytes(result.stdout)
        self.initialise_geometry()

    def initialise_geometry(self) -> None:
        self._call("resize", {"columns": self.start_cols, "rows": self.start_rows})
        wait_until(lambda: self.size() == (self.start_cols, self.start_rows),
                   f"rex initial resize to {self.start_cols}x{self.start_rows}")
        self.cols, self.rows = self.start_cols, self.start_rows
        time.sleep(0.2)

    def _call(self, method: str, payload: dict | None = None,
              *, check: bool = True) -> subprocess.CompletedProcess:
        if not self.session or not self.block:
            raise RuntimeError("rex session not started")
        args = ["block", "call", "-s", self.session, "-b", self.block, method]
        if payload is not None:
            args.append(json.dumps(payload))
        return self._rex(args, check=check)

    def size(self) -> tuple[int, int]:
        result = self._call("size")
        payload = json.loads(result.stdout.decode())
        return int(payload["columns"]), int(payload["rows"])

    def resize(self, cols: int, rows: int) -> None:
        self._call("resize", {"columns": cols, "rows": rows})
        wait_until(lambda: self.size() == (cols, rows),
                   f"rex resize to {cols}x{rows}")
        self.cols, self.rows = cols, rows
        time.sleep(0.2)

    def _format_active(self, fmt: str, cols: int, rows: int) -> bytes:
        payload = {
            "format": fmt,
            "area": {
                "from": {"tag": "active", "x": 0, "y": 0},
                "to": {"tag": "active", "x": cols - 1, "y": rows - 1},
            },
            "trim": True,
        }
        result = self._call("format", payload)
        data = json.loads(result.stdout.decode())
        return data.get("content", "").encode()

    def capture(self) -> tuple[bytes, bytes, bytes, bytes, tuple[int, int]]:
        if not self.session or not self.block:
            raise RuntimeError("rex session not started")
        size = self.size()
        active = self._format_active("text", *size)
        active_vt = self._format_active("vt", *size)
        full = self._rex([
            "capture", "-s", self.session, "-b", self.block,
            "--format=text", "--trim",
        ]).stdout
        full_vt = self._rex([
            "capture", "-s", self.session, "-b", self.block,
            "--format=vt", "--trim",
        ]).stdout
        return active, full, active_vt, full_vt, size

    def close(self) -> None:
        if not self.session:
            return
        try:
            self._rex(["kill", self.session], check=False, timeout=8)
        except Exception:
            pass
        self.session = None
        self.block = None


class WezTermDriver(DriverBase):
    name = "wezterm"

    def __init__(self, case_dir: Path, cols: int, rows: int):
        super().__init__(case_dir, cols, rows)
        self.wez = shutil.which("wezterm", path=PATH_VALUE)
        self.mux = shutil.which("wezterm-mux-server", path=PATH_VALUE)
        if not self.wez or not self.mux:
            raise RuntimeError("wezterm binaries unavailable on PATH")
        self.server_home = case_dir / "wez-home"
        self.server_home.mkdir(parents=True, exist_ok=True)
        self.socket_path = self.server_home / ".local" / "share" / "wezterm" / "sock"
        self.pid_path = self.socket_path.parent / "pid"
        self.server_pid: int | None = None
        self.env = {
            "HOME": str(self.server_home),
            "PATH": PATH_VALUE,
            "TERM": "xterm-256color",
            "LANG": "en_US.UTF-8",
            "WEZTERM_UNIX_SOCKET": str(self.socket_path),
        }
        self.server_cols = cols
        self.dummy_pane: int | None = None
        self.resized_by_split = False

    def _assert_owned_server(self) -> None:
        if not self.socket_path.is_socket():
            raise RuntimeError(f"private wezterm socket missing: {self.socket_path}")
        if self.server_pid is None:
            if not self.pid_path.exists():
                raise RuntimeError("private wezterm pid file missing")
            self.server_pid = int(self.pid_path.read_text().strip())
        result = subprocess.run(
            ["ps", "-p", str(self.server_pid), "-o", "command="],
            capture_output=True, text=True, check=False,
        )
        command = result.stdout.strip()
        if result.returncode != 0 or str(self.case_dir.resolve()) not in command \
                and str(self.case_dir) not in command:
            raise RuntimeError(f"wezterm server identity check failed: {command!r}")
        panes = self._panes()
        pane0 = next((pane for pane in panes if int(pane.get("pane_id", -1)) == 0), None)
        if pane0 is None:
            raise RuntimeError("private wezterm pane 0 identity check failed")
        cwd = pane0.get("cwd", "")
        expected = (self.case_dir / "work").resolve()
        actual = Path(cwd.removeprefix("file://")).resolve() if cwd else None
        if actual != expected:
            raise RuntimeError(
                f"private wezterm cwd mismatch: expected {expected}, got {actual}"
            )

    def _cli(self, args: list[str], *, check: bool = True,
             timeout: float = 15.0) -> subprocess.CompletedProcess:
        argv = [self.wez, "cli", "--no-auto-start", "--prefer-mux", *args]
        self._log(argv)
        return run(argv, env=self.env, timeout=timeout, check=check)

    def _panes(self) -> list[dict]:
        result = self._cli(["list", "--format", "json"])
        return json.loads(result.stdout.decode() or "[]")

    def _pane0_size(self) -> tuple[int, int]:
        for pane in self._panes():
            if int(pane["pane_id"]) == 0:
                return int(pane["size"]["cols"]), int(pane["size"]["rows"])
        raise RuntimeError("wezterm pane 0 missing")

    def _pane0_cwd(self) -> Path | None:
        for pane in self._panes():
            if int(pane.get("pane_id", -1)) == 0 and pane.get("cwd"):
                return Path(pane["cwd"].removeprefix("file://")).resolve()
        return None

    def start(self) -> None:
        # Start with a 131-column window for resize cases so a 50-column dummy
        # right pane leaves pane 0 at 80 columns.  Fresh cases need no split.
        self.server_cols = 131 if self.start_cols == 80 else self.start_cols
        launch = _launch_argv(self.case_dir, self.cols, self.rows)
        argv = [
            self.mux, "--skip-config", "--daemonize",
            "--config", f"initial_cols={self.server_cols}",
            "--config", f"initial_rows={self.start_rows}",
            "--cwd", str(self.case_dir / "work"), "--", *launch,
        ]
        self._log(argv)
        run(argv, env=self.env)
        wait_until(lambda: self.socket_path.is_socket(), "wezterm private socket")
        wait_until(lambda: len(self._panes()) >= 1, "wezterm pane 0")
        wait_until(lambda: self._pane0_cwd() == (self.case_dir / "work").resolve(),
                   "wezterm pane 0 cwd")
        self._assert_owned_server()
        self.initialise_geometry()

    def initialise_geometry(self) -> None:
        if self.start_cols == 80:
            self._assert_owned_server()
            result = self._cli([
                "split-pane", "--pane-id", "0", "--right", "--cells", "50",
                "--", "/bin/sleep", "120",
            ])
            self.dummy_pane = int(result.stdout.decode().strip())
            wait_until(lambda: self._pane0_size() == (80, self.start_rows),
                       "wezterm split to 80 columns")
            self.resized_by_split = True
            self.cols = 80
            time.sleep(0.2)

    def size(self) -> tuple[int, int]:
        return self._pane0_size()

    def resize(self, cols: int, rows: int) -> None:
        if rows != self.rows:
            raise RuntimeError("wezterm driver only resizes width via split")
        self._assert_owned_server()
        current_cols, current_rows = self.size()
        if current_rows != rows:
            raise RuntimeError(f"unexpected wezterm rows {current_rows} != {rows}")
        delta = abs(cols - current_cols)
        direction = "Left" if cols < current_cols else "Right"
        if delta:
            self._cli([
                "adjust-pane-size", "--pane-id", "0", direction,
                "--amount", str(delta),
            ])
        wait_until(lambda: self.size() == (cols, rows),
                   f"wezterm resize to {cols}x{rows}")
        self.cols, self.rows = cols, rows
        time.sleep(0.25)

    def capture(self) -> tuple[bytes, bytes, bytes, bytes, tuple[int, int]]:
        size = self.size()
        active_args = [
            "--start-line", "0",
            "--end-line", str(size[1] - 1),
        ]
        active = self._cli([
            "get-text", "--pane-id", "0", *active_args,
        ]).stdout
        full = self._cli([
            "get-text", "--pane-id", "0", "--start-line", "-10000",
        ]).stdout
        active_vt = self._cli([
            "get-text", "--pane-id", "0", "--escapes", *active_args,
        ]).stdout
        full_vt = self._cli([
            "get-text", "--pane-id", "0", "--escapes",
            "--start-line", "-10000",
        ]).stdout
        return active, full, active_vt, full_vt, size

    def _server_command(self, pid: int) -> str:
        return subprocess.run(
            ["ps", "-p", str(pid), "-o", "command="],
            capture_output=True, text=True, check=False,
        ).stdout.strip()

    def _owned_pid(self) -> int | None:
        if self.server_pid is not None:
            return self.server_pid
        try:
            pid = int(self.pid_path.read_text().strip())
        except (OSError, ValueError):
            return None
        command = self._server_command(pid)
        if str(self.case_dir) in command or str(self.case_dir.resolve()) in command:
            return pid
        return None

    def close(self) -> None:
        try:
            self._assert_owned_server()
            for pane_id in (0, self.dummy_pane):
                if pane_id is None:
                    continue
                self._cli(["kill-pane", "--pane-id", str(pane_id)],
                          check=False, timeout=5)
        except Exception:
            pass
        pid = self._owned_pid()
        if pid is None:
            return
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            return
        deadline = time.monotonic() + 2.0
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(0.05)
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


# ---------------------------------------------------------------------------
# Scenarios and analysis


DRIVERS = {
    "tmux": TmuxDriver,
    "rex": RexDriver,
    "wezterm": WezTermDriver,
}


def _prepare_case_dir(case_dir: Path) -> None:
    case_dir.mkdir(parents=True, exist_ok=True)
    (case_dir / "acks").mkdir(exist_ok=True)
    (case_dir / "work").mkdir(exist_ok=True)
    (case_dir / "fixture-home").mkdir(exist_ok=True)


def _start_and_ready(driver: DriverBase, case_dir: Path) -> None:
    driver.start()
    wait_until(lambda: driver.size() == (driver.start_cols if driver.start_cols == 57 else driver.cols,
                                          driver.start_rows),
               f"{driver.name} initial geometry", timeout=10)
    (case_dir / "GO").write_text("go\n")
    wait_until(lambda: (case_dir / "READY").exists(), "fixture ready", timeout=12)
    time.sleep(0.25)


def _record_size_check(case_dir: Path, expected: tuple[int, int],
                       actual: tuple[int, int]) -> None:
    if actual != expected:
        raise RuntimeError(
            f"dimension mismatch: expected {expected[0]}x{expected[1]}, "
            f"got {actual[0]}x{actual[1]}"
        )


def run_case(terminal: str, case: str, out_root: Path) -> dict:
    case_dir = out_root / terminal / case
    _prepare_case_dir(case_dir)
    driver = DRIVERS[terminal](case_dir, 80 if case != "fresh57" else 57, TERM_ROWS)
    stages: list[dict] = []
    error: str | None = None
    try:
        _start_and_ready(driver, case_dir)
        size = driver.size()
        if case == "fresh57":
            expected = (57, TERM_ROWS)
            _record_size_check(case_dir, expected, size)
            driver.send({"op": "draw", "width": 57})
            active, full, active_vt, full_vt, size = driver.capture()
            stage = "01-initial-57x30"
            _write_stage_files(case_dir, stage, active=active, full=full,
                               active_vt=active_vt, full_vt=full_vt, size=size)
            stages.append({"stage": stage, "size": list(size)})
            driver.send({"op": "quit"})
        else:
            expected = (80, TERM_ROWS)
            _record_size_check(case_dir, expected, size)
            driver.send({"op": "draw", "width": 80})
            active, full, active_vt, full_vt, size = driver.capture()
            _write_stage_files(case_dir, "01-initial-80x30", active=active,
                               full=full, active_vt=active_vt,
                               full_vt=full_vt, size=size)
            stages.append({"stage": "01-initial-80x30", "size": list(size)})

            driver.resize(50, TERM_ROWS)
            active, full, active_vt, full_vt, size = driver.capture()
            _write_stage_files(case_dir, "02-after-resize-50x30", active=active,
                               full=full, active_vt=active_vt,
                               full_vt=full_vt, size=size)
            stages.append({"stage": "02-after-resize-50x30", "size": list(size)})

            policy = "clear" if case == "sequence-clear" else "purge"
            driver.send({"op": "replay", "policy": policy, "width": 50})
            active, full, active_vt, full_vt, size = driver.capture()
            stage = f"03-after-replay-{policy}-50x30"
            _write_stage_files(case_dir, stage, active=active, full=full,
                               active_vt=active_vt, full_vt=full_vt, size=size)
            stages.append({"stage": stage, "size": list(size)})

            driver.resize(80, TERM_ROWS)
            active, full, active_vt, full_vt, size = driver.capture()
            _write_stage_files(case_dir, "04-after-resize-80x30", active=active,
                               full=full, active_vt=active_vt,
                               full_vt=full_vt, size=size)
            stages.append({"stage": "04-after-resize-80x30", "size": list(size)})

            driver.send({"op": "replay", "policy": policy, "width": 80})
            active, full, active_vt, full_vt, size = driver.capture()
            stage = f"05-after-replay-{policy}-80x30"
            _write_stage_files(case_dir, stage, active=active, full=full,
                               active_vt=active_vt, full_vt=full_vt, size=size)
            stages.append({"stage": stage, "size": list(size)})
            driver.send({"op": "quit"})
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        # Best-effort final capture for diagnosis.
        try:
            active, full, active_vt, full_vt, size = driver.capture()
            _write_stage_files(case_dir, "99-error-state", active=active,
                               full=full, active_vt=active_vt,
                               full_vt=full_vt, size=size,
                               extra={"error": error})
        except Exception as capture_exc:
            error += f"; capture failed: {capture_exc}"
    finally:
        try:
            driver.close()
        except Exception as close_exc:
            if error is None:
                error = f"close failed: {close_exc}"
    metadata = {
        "terminal": terminal,
        "case": case,
        "driver": driver.name,
        "status": "error" if error else "ok",
        "error": error,
        "start_geometry": [driver.start_cols, driver.start_rows],
        "stages": stages,
        "commands": driver.command_log,
        "raw_bytes": (case_dir / "raw.bin").stat().st_size
        if (case_dir / "raw.bin").exists() else 0,
    }
    _atomic_write(case_dir / "metadata.json", json.dumps(metadata, indent=2) + "\n")
    return metadata


ANSI_RE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07]*(?:\x07|\x1b\\)")


def strip_ansi(text: str) -> str:
    return ANSI_RE.sub("", text)


def analyze_text(text: str) -> dict:
    markers = MARKER_RE.findall(text)
    counts = Counter(markers)
    transcript_counts = {
        marker: counts.get(marker, 0)
        for marker in EXPECTED_TRANSCRIPT_MARKERS
    }
    transcript_total = sum(transcript_counts.values())
    transcript_extra = sum(max(0, count - 1) for count in transcript_counts.values())
    pre_total = sum(count for marker, count in counts.items() if marker.startswith("PRE-"))
    pre_extra = sum(max(0, count - 1) for marker, count in counts.items()
                    if marker.startswith("PRE-"))
    first_seen: list[str] = []
    seen = set()
    for marker in markers:
        if marker in EXPECTED_TRANSCRIPT_SET and marker not in seen:
            seen.add(marker)
            first_seen.append(marker)
    expected_index = {
        marker: index for index, marker in enumerate(EXPECTED_TRANSCRIPT_MARKERS)
    }
    positions = [expected_index[marker] for marker in first_seen]
    ordered_subset_ok = all(
        later > earlier for earlier, later in zip(positions, positions[1:])
    )
    expected_suffix_ok = bool(first_seen) and ordered_subset_ok \
        and positions[-1] == len(EXPECTED_TRANSCRIPT_MARKERS) - 1 \
        and positions[0] == len(EXPECTED_TRANSCRIPT_MARKERS) - len(first_seen)
    duplicate_markers = {
        marker: count for marker, count in sorted(counts.items()) if count > 1
    }
    missing = [
        marker for marker in EXPECTED_TRANSCRIPT_MARKERS
        if transcript_counts[marker] == 0
    ]
    return {
        "pre_occurrences": pre_total,
        "pre_extra_occurrences": pre_extra,
        "transcript_occurrences": transcript_total,
        "transcript_extra_occurrences": transcript_extra,
        "duplicate_markers": duplicate_markers,
        "missing_transcript_markers": missing,
        "first_occurrence_order_ok": first_seen == EXPECTED_TRANSCRIPT_MARKERS,
        "ordered_subset_ok": ordered_subset_ok,
        "expected_suffix_ok": expected_suffix_ok,
        "first_seen_marker": first_seen[0] if first_seen else None,
        "last_seen_marker": first_seen[-1] if first_seen else None,
        "marker_occurrences_total": len(markers),
    }


def analyze_case(case_dir: Path) -> dict:
    stages: list[dict] = []
    for meta_path in sorted(case_dir.glob("*.meta.json")):
        stage = meta_path.name[:-len(".meta.json")]
        meta = json.loads(meta_path.read_text())
        cols = int(meta["columns"])
        rows = int(meta["rows"])
        active_text = (case_dir / f"{stage}.active.txt").read_text(errors="replace")
        full_text = (case_dir / f"{stage}.full.txt").read_text(errors="replace")
        active_plain_lines = [strip_ansi(line) for line in active_text.splitlines()]
        full_plain_lines = [strip_ansi(line) for line in full_text.splitlines()]
        active = analyze_text(active_text)
        full = analyze_text(full_text)
        active["nonempty_lines"] = sum(1 for line in active_plain_lines if line.strip())
        active["lines_over_columns"] = [
            {"width": len(line), "text": line[:120]}
            for line in active_plain_lines if len(line) > cols
        ]
        active["max_plain_line_width"] = max((len(line) for line in active_plain_lines),
                                              default=0)
        full["nonempty_lines"] = sum(1 for line in full_plain_lines if line.strip())
        full["max_plain_line_width"] = max((len(line) for line in full_plain_lines),
                                            default=0)
        stages.append({
            "stage": stage,
            "columns": cols,
            "rows": rows,
            "active": active,
            "full": full,
        })
    metadata_path = case_dir / "metadata.json"
    metadata = json.loads(metadata_path.read_text()) if metadata_path.exists() else {}
    return {"metadata": metadata, "stages": stages}


def tool_version(argv: list[str]) -> str:
    try:
        result = subprocess.run(argv, capture_output=True, timeout=8, check=False)
        text = (result.stdout or result.stderr).decode(errors="replace").strip()
        return text.splitlines()[0] if text else f"exit {result.returncode}"
    except Exception as exc:
        return f"unavailable: {exc}"


def _which(name: str) -> str | None:
    return shutil.which(name) or shutil.which(name, path=PATH_VALUE)


def collect_environment() -> dict:
    git_head = "unknown"
    try:
        git_head = run(["git", "rev-parse", "HEAD"]).stdout.decode().strip()
    except Exception:
        pass
    try:
        git_status = run(["git", "status", "--porcelain"]).stdout.decode()
    except Exception:
        git_status = ""
    return {
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "hostname": socket.gethostname(),
        "platform": platform.platform(),
        "macos": tool_version(["sw_vers"]),
        "machine": platform.machine(),
        "python": sys.version.split()[0],
        "git_head": git_head,
        "git_dirty": bool(git_status.strip()),
        "script_sha256": hashlib.sha256(SCRIPT_PATH.read_bytes()).hexdigest(),
        "terminals": {
            "rex": tool_version([_which("rex") or "rex", "version"]),
            "tmux": tool_version([_which("tmux") or "tmux", "-V"]),
            "wezterm": tool_version([_which("wezterm") or "wezterm", "--version"]),
        },
    }


def available_terminals(requested: list[str]) -> list[str]:
    result = []
    if "rex" in requested and _which("rex"):
        result.append("rex")
    if "tmux" in requested and _which("tmux"):
        result.append("tmux")
    if "wezterm" in requested and _which("wezterm") \
            and _which("wezterm-mux-server"):
        result.append("wezterm")
    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="mode", required=True)

    run_parser = sub.add_parser("run", help="run terminal matrix")
    run_parser.add_argument("--output", required=True)
    run_parser.add_argument("--terminals", default="rex,tmux,wezterm")
    run_parser.add_argument("--cases", default="sequence-clear,sequence-purge,fresh57")

    pre_parser = sub.add_parser("fixture-pre", help=argparse.SUPPRESS)
    pre_parser.add_argument("--raw", required=True)
    app_parser = sub.add_parser("fixture-app", help=argparse.SUPPRESS)
    app_parser.add_argument("--raw", required=True)
    app_parser.add_argument("--commands", required=True)
    app_parser.add_argument("--ready", required=True)
    app_parser.add_argument("--acks", required=True)

    args = parser.parse_args(argv)
    if args.mode == "fixture-pre":
        return fixture_pre(Path(args.raw))
    if args.mode == "fixture-app":
        return fixture_app(Path(args.raw), Path(args.commands),
                           Path(args.ready), Path(args.acks))

    output = Path(args.output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    requested_terms = [item.strip() for item in args.terminals.split(",") if item.strip()]
    cases = [item.strip() for item in args.cases.split(",") if item.strip()]
    unknown = [name for name in requested_terms if name not in DRIVERS]
    if unknown:
        raise SystemExit(f"unknown terminal(s): {', '.join(unknown)}")
    terminals = available_terminals(requested_terms)
    if not terminals:
        raise SystemExit(
            f"no requested terminals available: {', '.join(requested_terms)}"
        )
    missing_terminals = [name for name in requested_terms if name not in terminals]
    if missing_terminals:
        print(f"unavailable terminals skipped: {', '.join(missing_terminals)}",
              file=sys.stderr)
    env_meta = collect_environment()
    env_meta["requested_terminals"] = requested_terms
    env_meta["available_terminals"] = terminals
    env_meta["missing_terminals"] = missing_terminals
    env_meta["cases"] = cases
    env_meta["fixture"] = {
        "pre_lines": PRE_LINES,
        "transcript_markers": len(EXPECTED_TRANSCRIPT_MARKERS),
        "transcript_rows": len(EXPECTED_TRANSCRIPT_MARKERS),
        "clear_visible": CLEAR_VISIBLE.hex(" "),
        "purge_and_clear": PURGE_AND_CLEAR.hex(" "),
        "message_count": MESSAGE_COUNT,
    }
    (output / "metadata.json").write_text(json.dumps(env_meta, indent=2) + "\n")

    results: dict[str, dict] = {}
    failures = 0
    for terminal in terminals:
        results[terminal] = {}
        for case in cases:
            meta = run_case(terminal, case, output)
            analysis = analyze_case(output / terminal / case)
            results[terminal][case] = analysis
            if meta["status"] != "ok":
                failures += 1
            print(f"{terminal}/{case}: {meta['status']} "
                  f"raw={meta['raw_bytes']} bytes", flush=True)
            if meta["error"]:
                print(f"  error: {meta['error']}", flush=True)
    summary_path = output / "summary.json"
    summary_path.write_text(json.dumps(results, indent=2) + "\n")
    print(f"summary: {summary_path}")
    return 1 if failures else 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except KeyboardInterrupt:
        raise SystemExit(130)
