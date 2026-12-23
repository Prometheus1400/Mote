#!/usr/bin/env python3
"""Phase 9E release-binary probes: reflow timing and isolated saved-history matrix.

This probe only launches the Mote binary under test, offline, with a fresh
throwaway HOME/store/work tree and a scrubbed environment.  No provider,
credentials, network, or user terminal sessions are used.  It reuses the
existing offline helpers in first_frame.py, release_probe.py, and
replay_probe.py.

Subcommands
-----------
timing
    Measure a release binary under a fresh pty with 10 or 10000 seeded scripted
    history entries:
      * spawn -> first editable composer frame (caret + placeholder);
      * startup output settling (bounded; baseline 10000-entry history may still
        be streaming);
      * key echo latency before resize and during each width resize;
      * time from each resize to quiescence, including the final resize;
      * bytes emitted after each resize, clear/purge counts, transcript-tail
        occurrences (replay proxy), and replay bytes.

    Definitions (external terminal-output metrics):
      - stable: no new pty bytes for --quiet-ms.  `resize_to_stable_ms` is the
        last emitted byte timestamp relative to the resize trigger; the probe
        additionally reports how long confirmation took (including --quiet-ms).
      - replay_count: occurrences of the exact final seeded assistant text
        `seed-tail-<entries>` in bytes emitted after the resize trigger.  A full
        transcript replay includes this tail once; a live-frame-only redraw
        emits zero.
      - replay_bytes: bytes from the first screen clear (ESC[2J/ESC[3J) in the
        resize output through the end of that resize's output; if no clear is
        emitted but the transcript tail is emitted, bytes from the first tail
        occurrence through the end; otherwise zero.
      - erase_visible_count / erase_scrollback_count: ESC[2J / ESC[3J counts
        emitted after the resize trigger.
      - debounce_to_replay_ms: resize trigger -> first clear/purge (or first tail
        occurrence if no clear), separating debounce delay from rendering time.
      - rendering_ms: first clear/purge (or tail) -> last emitted byte of that
        resize when stable; null when the resize never settled in the budget.
    Rendered rows, internal reads, and peak retained source are internal writer
    metrics covered by the B/D tests; this external probe reports emitted bytes,
    pty output bursts, and transcript markers only.

    Pass --require-replay for post-9C runs: each resize stage must emit the
    visible clear, scrollback purge, and final transcript-tail replay.  Without
    it a live-frame-only or missed resize response is not a failure, so the
    pre-9C baseline remains measurable.

matrix
    Run the exact binary inside isolated Rex/tmux/WezTerm instances with
    prelaunch shell markers on screen and in scrollback, a temp offline JSONL
    store seeded with `[MOTE-U-n]`/`[MOTE-A-n]`/`[MOTE-TAIL-entries]` history,
    and a no-op temporary init plugin.  It captures active and full scrollback
    text/VT after startup, an optional draft key, and each resize stage, then
    counts every prelaunch and transcript marker (missing/extra/duplicates/order)
    and whether prelaunch shell history survives or is erased.  Every session is
    private and closed in a finally block.

Examples:
  python3 -B experiments/03-inline-terminal-rendering/release_reflow_probe.py \
      timing --binary target/release/mote --output /tmp/mote-9e-timing-before \
      --entries 10,10000 --runs 1 --resize 50,80

  python3 -B experiments/03-inline-terminal-rendering/release_reflow_probe.py \
      matrix --binary target/release/mote --output /tmp/mote-9e-matrix-before \
      --terminals rex,tmux,wezterm --entries 10 \
      --resize-sequence 50x30,80x30 --draft-key Q
"""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import importlib.util
import json
import os
import platform
import pty
import re
import shutil
import signal
import socket
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import time
from collections import Counter
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve()
HERE = SCRIPT_PATH.parent
REPO_ROOT = HERE.parent.parent.resolve()
SANDBOX_PROFILE = "(version 1)(allow default)(deny network-outbound)"
PATH_VALUE = "/opt/homebrew/bin:/usr/bin:/bin"
CLEAR_VISIBLE = b"\x1b[2J"
CLEAR_SCROLLBACK = b"\x1b[3J"


def _load_module(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, str(HERE / filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ff = _load_module("mote_first_frame", "first_frame.py")
rp = _load_module("mote_release_probe", "release_probe.py")
replay = _load_module("mote_replay_probe", "replay_probe.py")
Probe = rp.Probe


# ---------------------------------------------------------------------------
# Shared helpers


def sha256_file(path: str | os.PathLike) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def copy_binary_outside_tree(binary: str, keep: bool):
    binary = os.path.abspath(binary)
    if not os.path.isfile(binary) or not os.access(binary, os.X_OK):
        raise SystemExit(f"binary not executable: {binary}")
    source_sha = sha256_file(binary)
    tmp = tempfile.mkdtemp(prefix="mote-release-reflow-bin-")
    copy = os.path.join(tmp, "mote")
    shutil.copy2(binary, copy)
    os.chmod(copy, 0o755)
    real = os.path.realpath(copy)
    if real == str(REPO_ROOT) or real.startswith(str(REPO_ROOT) + os.sep):
        shutil.rmtree(tmp, ignore_errors=True)
        raise SystemExit("binary copy landed inside the source tree")
    copy_sha = sha256_file(copy)
    if copy_sha != source_sha:
        shutil.rmtree(tmp, ignore_errors=True)
        raise SystemExit("binary copy checksum changed during copy")
    return copy, tmp, source_sha, not keep


def write_json(path: Path, payload) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(payload, indent=2, sort_keys=False) + "\n")
    tmp.replace(path)


def tool_version(argv: list[str]) -> str:
    try:
        result = subprocess.run(argv, capture_output=True, timeout=8, check=False)
        text = (result.stdout or result.stderr).decode(errors="replace").strip()
        return text.splitlines()[0] if text else f"exit {result.returncode}"
    except Exception as exc:
        return f"unavailable: {exc}"


def probe_environment() -> dict:
    git_head = "unknown"
    try:
        git_head = subprocess.run(
            ["git", "rev-parse", "HEAD"], capture_output=True, text=True,
            check=True, cwd=str(REPO_ROOT),
        ).stdout.strip()
    except Exception:
        pass
    git_dirty = False
    try:
        status = subprocess.run(
            ["git", "status", "--porcelain"], capture_output=True, text=True,
            check=True, cwd=str(REPO_ROOT),
        ).stdout
        git_dirty = bool(status.strip())
    except Exception:
        pass
    return {
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "hostname": socket.gethostname(),
        "platform": platform.platform(),
        "macos": tool_version(["sw_vers"]),
        "machine": platform.machine(),
        "python": sys.version.split()[0],
        "git_head": git_head,
        "git_dirty": git_dirty,
        "probe_script_sha256": sha256_file(SCRIPT_PATH),
        "tools": {
            "rex": tool_version([replay._which("rex") or "rex", "version"]),
            "tmux": tool_version([replay._which("tmux") or "tmux", "-V"]),
            "wezterm": tool_version([replay._which("wezterm") or "wezterm", "--version"]),
        },
    }


def _ms(start: float, end: float) -> float:
    return round((end - start) * 1000.0, 1)


def _winsize_fd(fd: int, rows: int, cols: int) -> None:
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


# ---------------------------------------------------------------------------
# Timing probe


def _pump_timed(probe, timeout: float) -> bool:
    before = len(probe.buffer)
    probe.pump(timeout)
    after = len(probe.buffer)
    if after > before:
        probe.events.append((after, time.monotonic()))
        return True
    return False


def _wait_prompt(probe, timeout: float) -> bool:
    deadline = time.monotonic() + timeout
    while True:
        if rp.PROMPT_MARKER.search(ff.stripped(bytes(probe.buffer))):
            return True
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False
        _pump_timed(probe, min(0.01, remaining))


def _wait_key_echo(probe, from_at: int, key: str, timeout: float):
    needle = key + ff.CURSOR
    deadline = time.monotonic() + timeout
    while True:
        tail = bytes(probe.buffer[from_at:])
        if len(tail) > 32768:
            tail = tail[-32768:]
        if needle in ff.stripped(tail):
            return True, time.monotonic()
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False, None
        _pump_timed(probe, min(0.005, remaining))


def _wait_quiet(probe, timeout: float, quiet_s: float,
                initial_last_data: float | None = None):
    """Wait until no new pty bytes arrive for quiet_s.

    Returns (stable, last_data_timestamp, observed_at).  The quiet requirement
    is measured from the last observed byte, including bytes read before this
    call only when the caller supplies initial_last_data.
    """
    now = time.monotonic()
    last_data = initial_last_data if initial_last_data is not None else now
    deadline = now + timeout
    last_len = len(probe.buffer)
    while True:
        now = time.monotonic()
        if now - last_data >= quiet_s:
            return True, last_data, now
        if now >= deadline:
            return False, last_data, now
        slice_s = min(0.01, deadline - now, max(0.001, quiet_s - (now - last_data)))
        _pump_timed(probe, slice_s)
        if len(probe.buffer) > last_len:
            last_len = len(probe.buffer)
            last_data = time.monotonic()


def _event_ts(events, abs_offset: int, fallback: float) -> float:
    for end_offset, timestamp in events:
        if end_offset > abs_offset:
            return timestamp
    return fallback


def _analyze_resize_slice(slice_bytes: bytes, start_offset: int,
                          events_slice, t_resize: float, stable: bool,
                          observed_at: float, last_data: float,
                          entries: int) -> dict:
    raw_len = len(slice_bytes)
    clear_visible = slice_bytes.count(CLEAR_VISIBLE)
    clear_scrollback = slice_bytes.count(CLEAR_SCROLLBACK)
    tail_token = f"seed-tail-{entries}".encode()
    tail_count = slice_bytes.count(tail_token)

    erase_positions = [
        pos for pos in (
            slice_bytes.find(CLEAR_VISIBLE),
            slice_bytes.find(CLEAR_SCROLLBACK),
        ) if pos >= 0
    ]
    tail_pos = slice_bytes.find(tail_token)
    if erase_positions:
        replay_start = min(erase_positions)
        replay_start_kind = "erase"
    elif tail_pos >= 0:
        replay_start = tail_pos
        replay_start_kind = "tail"
    else:
        replay_start = None
        replay_start_kind = None
    replay_bytes = raw_len - replay_start if replay_start is not None else 0

    events = [(end, ts) for end, ts in events_slice if end > start_offset]
    first_output_ts = events[0][1] if events else None
    last_output_ts = events[-1][1] if events else None
    replay_start_ts = None
    if replay_start is not None:
        replay_start_ts = _event_ts(events, start_offset + replay_start, t_resize)

    return {
        "output_bytes": raw_len,
        "output_events": len(events),
        "erase_visible_count": clear_visible,
        "erase_scrollback_count": clear_scrollback,
        "replay_count": tail_count,
        "replay_bytes": replay_bytes,
        "replay_start_kind": replay_start_kind,
        "resize_to_first_output_ms": (
            _ms(t_resize, first_output_ts) if first_output_ts is not None else None
        ),
        "resize_to_last_output_ms": (
            _ms(t_resize, last_output_ts) if last_output_ts is not None else None
        ),
        "resize_to_stable_ms": (
            _ms(t_resize, last_output_ts) if stable and last_output_ts is not None
            else (0.0 if stable else None)
        ),
        "resize_to_stable_confirmed_ms": (
            _ms(t_resize, observed_at) if stable else None
        ),
        "debounce_to_replay_ms": (
            _ms(t_resize, replay_start_ts) if replay_start_ts is not None else None
        ),
        "rendering_ms": (
            _ms(replay_start_ts, last_output_ts)
            if stable and replay_start_ts is not None and last_output_ts is not None
            else None
        ),
        "stable": stable,
    }


def _cleanup_timing_child(pid: int, master: int, probe):
    status = None
    killed = False
    try:
        os.write(master, ff.CTRL_C)
    except OSError:
        pass
    try:
        probe.wait_for_cleared(0.8, len(probe.buffer))
    except Exception:
        pass
    try:
        os.write(master, ff.CTRL_C)
    except OSError:
        pass
    try:
        probe.wait_eof(2.0)
    except Exception:
        pass
    status = ff.reap(pid, 1.0)
    if status is None:
        killed = True
        ff.kill_and_reap(pid, probe)
        status = ff.reap(pid, 0.5)
    try:
        os.close(master)
    except OSError:
        pass
    return status, killed


def run_timing_once(binary_copy: str, tmp: str, entries: int, width: int,
                    height: int, resize_widths: list[int], opts) -> dict:
    store = os.path.join(tmp, "store")
    work = os.path.join(tmp, "work")
    rp.seed_store(store, work, entries)
    init = rp.write_plugin(os.path.join(tmp, "plugins"),
                           "noop.luau", "return {}\n")
    env = rp.scrubbed_env(tmp)
    args = [binary_copy, "--session", "s1", "--store", store,
            "--dir", work, "--init", init, "--home",
            os.path.join(tmp, "home")]

    result = {
        "entries": entries,
        "label": os.path.basename(tmp),
        "initial_geometry": [width, height],
        "resize_sequence": resize_widths,
        "spawn_to_first_editable_ms": None,
        "startup_stable": False,
        "startup_to_last_output_ms": None,
        "startup_to_stable_ms": None,
        "startup_output_bytes_before_resize": None,
        "pre_resize_key": None,
        "pre_resize_key_echo_observed": False,
        "pre_resize_key_echo_ms": None,
        "stages": [],
        "failures": [],
        "warnings": [],
        "killed": False,
        "exit_status": None,
        "raw_bytes": None,
        "raw_sha256": None,
    }

    t0 = time.monotonic()
    pid, master = pty.fork()
    if pid == 0:
        try:
            ff.set_winsize_child(height, width)
            os.chdir(work)
            os.execve(binary_copy, args, env)
        except BaseException:
            os._exit(127)
    probe = Probe(master)
    probe.events = []
    raw_path = None
    try:
        got_prompt = _wait_prompt(probe, opts.timeout)
        t_prompt = time.monotonic()
        if got_prompt:
            result["spawn_to_first_editable_ms"] = _ms(t0, t_prompt)
        else:
            result["failures"].append("editable prompt never appeared")
            return result

        last_data = probe.events[-1][1] if probe.events else t_prompt
        startup_stable, last_data, startup_observed = _wait_quiet(
            probe, opts.startup_timeout, opts.quiet_ms / 1000.0, last_data)
        result["startup_stable"] = startup_stable
        result["startup_to_last_output_ms"] = _ms(t0, last_data)
        result["startup_to_stable_ms"] = _ms(t0, last_data) if startup_stable else None
        result["startup_stable_confirmed_ms"] = (
            _ms(t0, startup_observed) if startup_stable else None
        )
        result["startup_output_bytes_before_resize"] = len(probe.buffer)

        # Baseline key echo before resizing.
        key0 = "Q"
        result["pre_resize_key"] = key0
        start = len(probe.buffer)
        t_key = time.monotonic()
        os.write(master, key0.encode())
        echo_ok, t_echo = _wait_key_echo(probe, start, key0, opts.echo_timeout)
        result["pre_resize_key_echo_observed"] = echo_ok
        result["pre_resize_key_echo_ms"] = (
            _ms(t_key, t_echo) if echo_ok and t_echo is not None else None
        )
        if not echo_ok:
            result["warnings"].append("pre-resize key was not echoed")

        # Give the key redraw a moment to settle when startup is already quiet.
        if startup_stable and probe.events:
            _wait_quiet(probe, min(1.0, opts.quiet_ms / 1000.0 * 2),
                        opts.quiet_ms / 1000.0, probe.events[-1][1])

        resize_keys = "WZKABC"
        for index, new_width in enumerate(resize_widths):
            key = resize_keys[index % len(resize_keys)]
            start_offset = len(probe.buffer)
            start_event = len(probe.events)
            t_resize = time.monotonic()
            _winsize_fd(master, height, new_width)
            os.write(master, key.encode())
            echo_ok, t_echo = _wait_key_echo(
                probe, start_offset, key, opts.echo_timeout)
            initial_last = probe.events[-1][1] if probe.events else t_resize
            stable, last_data, observed = _wait_quiet(
                probe, opts.stable_timeout, opts.quiet_ms / 1000.0, initial_last)
            slice_bytes = bytes(probe.buffer[start_offset:])
            stage = _analyze_resize_slice(
                slice_bytes, start_offset, probe.events[start_event:],
                t_resize, stable, observed, last_data, entries)
            stage.update({
                "columns": new_width,
                "rows": height,
                "key": key,
                "key_echo_observed": echo_ok,
                "resize_to_key_echo_ms": (
                    _ms(t_resize, t_echo) if echo_ok and t_echo is not None else None
                ),
            })
            result["stages"].append(stage)
            if not echo_ok:
                result["warnings"].append(
                    f"key {key!r} during resize to {new_width} columns was not echoed")
            if not stable:
                result["warnings"].append(
                    f"resize to {new_width} columns did not stabilize within "
                    f"{opts.stable_timeout:.1f}s")
            if opts.require_replay:
                missing = []
                if stage["erase_visible_count"] == 0:
                    missing.append("visible clear ESC[2J")
                if stage["erase_scrollback_count"] == 0:
                    missing.append("scrollback purge ESC[3J")
                if stage["replay_count"] == 0:
                    missing.append(f"transcript tail seed-tail-{entries}")
                if missing:
                    result["failures"].append(
                        f"resize to {new_width} columns lacks replacement replay "
                        f"evidence (missing {', '.join(missing)}; "
                        f"erase_visible_count={stage['erase_visible_count']}, "
                        f"erase_scrollback_count={stage['erase_scrollback_count']}, "
                        f"replay_count={stage['replay_count']}, "
                        f"output_bytes={stage['output_bytes']})")

        raw_bytes = bytes(probe.buffer)
        result["raw_bytes"] = len(raw_bytes)
        result["raw_sha256"] = hashlib.sha256(raw_bytes).hexdigest()
        if opts.save_raw:
            raw_path = os.path.join(tmp, "raw.bin")
            with open(raw_path, "wb") as handle:
                handle.write(raw_bytes)
            result["raw_trace"] = raw_path
    except Exception as exc:
        result["failures"].append(f"{type(exc).__name__}: {exc}")
    finally:
        status, killed = _cleanup_timing_child(pid, master, probe)
        result["exit_status"] = status
        result["killed"] = killed
        if status is None:
            result["failures"].append("child did not exit cleanly")
    return result


def summarize_timing(results: list[dict]) -> dict:
    groups: dict[str, dict] = {}
    by_entries: dict[int, list[dict]] = {}
    for item in results:
        by_entries.setdefault(item["entries"], []).append(item)
    for entries, items in sorted(by_entries.items()):
        def values(getter):
            out = []
            for item in items:
                value = getter(item)
                if value is not None:
                    out.append(value)
            return out

        final_stage = lambda item: (
            item["stages"][-1] if item.get("stages") else {}
        )
        first_run = items[0]
        groups[str(entries)] = {
            "runs": len(items),
            "first_run": {
                "spawn_to_first_editable_ms": first_run["spawn_to_first_editable_ms"],
                "startup_stable": first_run["startup_stable"],
                "startup_to_stable_ms": first_run["startup_to_stable_ms"],
                "pre_resize_key_echo_ms": first_run["pre_resize_key_echo_ms"],
                "final_resize_to_key_echo_ms": final_stage(first_run).get(
                    "resize_to_key_echo_ms"),
                "final_resize_to_stable_ms": final_stage(first_run).get(
                    "resize_to_stable_ms"),
                "final_resize_replay_count": final_stage(first_run).get(
                    "replay_count"),
                "final_resize_replay_bytes": final_stage(first_run).get(
                    "replay_bytes"),
            },
            "spawn_to_first_editable_ms": values(
                lambda item: item["spawn_to_first_editable_ms"]),
            "startup_stable_all": all(item["startup_stable"] for item in items),
            "startup_to_stable_ms": values(lambda item: item["startup_to_stable_ms"]),
            "pre_resize_key_echo_ms": values(
                lambda item: item["pre_resize_key_echo_ms"]),
            "final_resize_to_stable_ms": values(
                lambda item: final_stage(item).get("resize_to_stable_ms")),
            "final_resize_to_stable_confirmed_ms": values(
                lambda item: final_stage(item).get("resize_to_stable_confirmed_ms")),
            "final_resize_debounce_to_replay_ms": values(
                lambda item: final_stage(item).get("debounce_to_replay_ms")),
            "final_resize_rendering_ms": values(
                lambda item: final_stage(item).get("rendering_ms")),
            "final_resize_replay_count": values(
                lambda item: final_stage(item).get("replay_count")),
            "final_resize_replay_bytes": values(
                lambda item: final_stage(item).get("replay_bytes")),
            "final_resize_output_bytes": values(
                lambda item: final_stage(item).get("output_bytes")),
            "final_resize_erase_visible_count": values(
                lambda item: final_stage(item).get("erase_visible_count")),
            "final_resize_erase_scrollback_count": values(
                lambda item: final_stage(item).get("erase_scrollback_count")),
            "failures": [
                f"{item['label']}: {failure}"
                for item in items for failure in item.get("failures", [])
            ],
        }
    return groups


def run_timing(args) -> int:
    binary_copy, tmp_bin, sha, should_remove = copy_binary_outside_tree(
        args.binary, args.keep_binary)
    output = Path(args.output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    entry_sizes = [int(x) for x in args.entries.split(",") if x.strip()]
    resize_widths = [int(x) for x in args.resize.split(",") if x.strip()]
    if args.runs < 1:
        raise SystemExit("--runs must be >= 1")
    if args.quiet_ms <= 0 or args.timeout <= 0 or args.echo_timeout <= 0 \
            or args.startup_timeout <= 0 or args.stable_timeout <= 0:
        raise SystemExit("timeouts and quiet-ms must be positive")

    env_meta = probe_environment()
    env_meta.update({
        "mode": "timing",
        "binary_source": os.path.abspath(args.binary),
        "binary_copy": binary_copy,
        "binary_sha256": sha,
        "binary_bytes": os.path.getsize(args.binary),
        "offline_launch": "scrubbed env, temp HOME/store/work, no provider or connection",
        "options": {
            "entries": entry_sizes,
            "runs": args.runs,
            "width": args.width,
            "height": args.height,
            "resize_sequence": resize_widths,
            "quiet_ms": args.quiet_ms,
            "timeout_s": args.timeout,
            "echo_timeout_s": args.echo_timeout,
            "startup_timeout_s": args.startup_timeout,
            "stable_timeout_s": args.stable_timeout,
            "require_replay": args.require_replay,
            "save_raw": args.save_raw,
        },
        "metric_definitions": {
            "stable": "no new pty bytes for quiet_ms; resize_to_stable_ms is last emitted byte relative to resize trigger",
            "replay_count": "occurrences of exact seed-tail-<entries> text after resize trigger (full transcript replay proxy)",
            "replay_bytes": "bytes from first ESC[2J/ESC[3J after resize through end of resize output, else from first tail occurrence through end",
            "debounce_to_replay_ms": "resize trigger to first erase (or tail if no erase)",
            "rendering_ms": "first erase/tail to last emitted byte when stable",
            "internal_metrics": "rendered rows, internal reads, peak retained source are covered by B/D tests, not this external probe",
        },
    })
    write_json(output / "metadata.json", env_meta)

    results = []
    failures = []
    warnings = []
    try:
        for entries in entry_sizes:
            for run_index in range(args.runs):
                label = f"e{entries}-r{run_index + 1}"
                tmp = os.path.join(tmp_bin, f"run-{label}")
                os.makedirs(tmp, exist_ok=True)
                res = run_timing_once(
                    binary_copy, tmp, entries, args.width, args.height,
                    resize_widths, args)
                res["label"] = label
                if args.save_raw and res.get("raw_trace"):
                    raw_dest = output / f"raw-{label}.bin"
                    shutil.copyfile(res["raw_trace"], raw_dest)
                    res["raw_trace"] = str(raw_dest)
                results.append(res)
                write_json(output / f"timing-{label}.json", res)
                final = res["stages"][-1] if res["stages"] else {}
                print(
                    f"{label}: first_ms={res['spawn_to_first_editable_ms']} "
                    f"startup_stable={res['startup_stable']} "
                    f"startup_stable_ms={res['startup_to_stable_ms']} "
                    f"key_echo_ms={res['pre_resize_key_echo_ms']} "
                    f"final_key_echo_ms={final.get('resize_to_key_echo_ms')} "
                    f"final_stable_ms={final.get('resize_to_stable_ms')} "
                    f"replay_count={final.get('replay_count')} "
                    f"replay_bytes={final.get('replay_bytes')}",
                    flush=True,
                )
                for failure in res["failures"]:
                    print(f"  failure: {failure}", flush=True)
                    failures.append(f"{label}: {failure}")
                for warning in res.get("warnings", []):
                    print(f"  warning: {warning}", flush=True)
                    warnings.append(f"{label}: {warning}")
    finally:
        if should_remove:
            shutil.rmtree(os.path.dirname(binary_copy), ignore_errors=True)

    summaries = summarize_timing(results)
    summary = {
        "mode": "timing",
        "metadata_file": "metadata.json",
        "results": results,
        "summaries": summaries,
        "failures": failures,
        "warnings": warnings,
    }
    write_json(output / "summary.json", summary)
    print(f"summary: {output / 'summary.json'}")
    return 1 if failures else 0


# ---------------------------------------------------------------------------
# Saved-history matrix on the actual binary inside isolated terminals


MARKER_RE = re.compile(r"\[(PRE-\d{2}|MOTE-U-\d+|MOTE-A-\d+|MOTE-TAIL-\d+)\]")
PRE_MARKERS = [f"PRE-{i:02d}" for i in range(replay.PRE_LINES)]


def expected_matrix_markers(entries: int) -> list[str]:
    if entries < 2 or entries % 2:
        raise SystemExit("matrix --entries must be a positive even number")
    pairs = entries // 2
    expected = []
    for i in range(1, pairs + 1):
        expected.append(f"MOTE-U-{i}")
        expected.append(f"MOTE-A-{i}")
    expected.append(f"MOTE-TAIL-{entries}")
    return expected


def seed_store_marked(store_dir: str, work_dir: str, entries: int) -> list[str]:
    os.makedirs(store_dir, exist_ok=True)
    os.makedirs(work_dir, exist_ok=True)
    path = os.path.join(store_dir, "s1.jsonl")
    lines = [json.dumps({"mote_header": 1, "id": "s1", "directory": work_dir},
                        separators=(",", ":"), ensure_ascii=False)]
    pairs = entries // 2
    pos = 0
    for i in range(1, pairs + 1):
        pos += 2
        lines.append(json.dumps(
            {"pos": pos - 1,
             "entry": {"kind": "user", "text": f"[MOTE-U-{i}]"}},
            separators=(",", ":"), ensure_ascii=False))
        reply = f"[MOTE-A-{i}]"
        if i == pairs:
            reply += f" [MOTE-TAIL-{entries}]"
        lines.append(json.dumps(
            {"pos": pos,
             "entry": {"kind": "assistant",
                       "reply": {"text": reply, "calls": []}}},
            separators=(",", ":"), ensure_ascii=False))
    with open(path, "w", encoding="utf-8") as handle:
        handle.write("\n".join(lines) + "\n")
    return expected_matrix_markers(entries)


def _matrix_launch_argv(case_dir: Path, binary_copy: str) -> list[str]:
    go = case_dir / "GO"
    raw = case_dir / "raw.bin"
    work = case_dir / "work"
    home = case_dir / "home"
    store = case_dir / "store"
    init = case_dir / "plugins" / "init.luau"
    fixture_home = case_dir / "fixture-home"
    for directory in (work, home, store, fixture_home, case_dir / "plugins"):
        directory.mkdir(parents=True, exist_ok=True)
    shell_cmd = (
        "set -e\n"
        f"while [ ! -f {replay.shlex.quote(str(go))} ]; do /bin/sleep 0.02; done\n"
        f"{replay.shlex.quote(sys.executable)} -B "
        f"{replay.shlex.quote(str(HERE / 'replay_probe.py'))} fixture-pre "
        f"--raw {replay.shlex.quote(str(raw))}\n"
        f"cd {replay.shlex.quote(str(work))}\n"
        "exec /usr/bin/env -i "
        f"HOME={replay.shlex.quote(str(home))} "
        "PATH=/usr/bin:/bin TERM=xterm-256color LANG=en_US.UTF-8 "
        f"{replay.shlex.quote(binary_copy)} "
        f"--session s1 --store {replay.shlex.quote(str(store))} "
        f"--dir {replay.shlex.quote(str(work))} "
        f"--init {replay.shlex.quote(str(init))} "
        f"--home {replay.shlex.quote(str(home))}\n"
    )
    return [
        "/usr/bin/env", "-i",
        f"HOME={fixture_home}",
        f"PATH={PATH_VALUE}",
        "TERM=xterm-256color",
        "LANG=en_US.UTF-8",
        "/usr/bin/sandbox-exec", "-p", SANDBOX_PROFILE,
        "/bin/sh", "-c", shell_cmd,
    ]


def _capture_active_only(driver) -> bytes:
    if isinstance(driver, replay.TmuxDriver):
        return driver._tmux(
            ["capture-pane", "-p", "-t", driver.session]).stdout
    if isinstance(driver, replay.RexDriver):
        size = driver.size()
        return driver._format_active("text", *size)
    if isinstance(driver, replay.WezTermDriver):
        return driver._cli([
            "get-text", "--pane-id", "0",
            "--start-line", "0", "--end-line", str(driver.rows - 1),
        ]).stdout
    raise RuntimeError(f"unsupported driver {driver!r}")


def _capture_full_only(driver) -> bytes:
    if isinstance(driver, replay.TmuxDriver):
        return driver._tmux(
            ["capture-pane", "-p", "-S", "-", "-t", driver.session]).stdout
    if isinstance(driver, replay.RexDriver):
        return driver._rex([
            "capture", "-s", driver.session, "-b", driver.block,
            "--format=text", "--trim",
        ]).stdout
    if isinstance(driver, replay.WezTermDriver):
        return driver._cli([
            "get-text", "--pane-id", "0", "--start-line", "-10000",
        ]).stdout
    raise RuntimeError(f"unsupported driver {driver!r}")


def _driver_type_text(driver, text: str) -> None:
    if isinstance(driver, replay.TmuxDriver):
        driver._tmux(["send-keys", "-t", driver.session, "-l", text])
        return
    if isinstance(driver, replay.RexDriver):
        driver._rex(["send", "-s", driver.session, "-b", driver.block, text])
        return
    if isinstance(driver, replay.WezTermDriver):
        driver._cli(["send-text", "--pane-id", "0", "--no-paste", text])
        return
    raise RuntimeError(f"unsupported driver {driver!r}")


def _wait_matrix_prompt(driver, timeout: float):
    deadline = time.monotonic() + timeout
    last_text = ""
    while time.monotonic() < deadline:
        active = _capture_active_only(driver)
        last_text = ff.stripped(active)
        if ff.PLACEHOLDER in last_text or ff.CURSOR in last_text:
            return True, last_text
        time.sleep(0.08)
    return False, last_text


def _wait_matrix_quiet(driver, quiet_s: float, timeout: float):
    deadline = time.monotonic() + timeout
    last_sig = None
    last_change = time.monotonic()
    while time.monotonic() < deadline:
        active = _capture_active_only(driver)
        full = _capture_full_only(driver)
        sig = hashlib.sha256(active + b"\0" + full).digest()
        now = time.monotonic()
        if sig != last_sig:
            last_sig = sig
            last_change = now
        elif now - last_change >= quiet_s:
            return True, last_change
        time.sleep(0.06)
    return False, last_change


def analyze_matrix_text(text: str, expected_transcript: list[str]) -> dict:
    markers = MARKER_RE.findall(replay.strip_ansi(text))
    counts = Counter(markers)
    pre_counts = {m: counts.get(m, 0) for m in PRE_MARKERS}
    transcript_counts = {m: counts.get(m, 0) for m in expected_transcript}
    pre_total = sum(pre_counts.values())
    pre_present = sum(1 for count in pre_counts.values() if count > 0)
    pre_extra = sum(max(0, count - 1) for count in pre_counts.values())
    transcript_total = sum(transcript_counts.values())
    transcript_extra = sum(max(0, count - 1)
                           for count in transcript_counts.values())
    expected_set = set(expected_transcript)
    first_seen = []
    seen = set()
    for marker in markers:
        if marker in expected_set and marker not in seen:
            seen.add(marker)
            first_seen.append(marker)
    expected_index = {m: i for i, m in enumerate(expected_transcript)}
    positions = [expected_index[m] for m in first_seen]
    ordered_subset_ok = all(
        later > earlier for earlier, later in zip(positions, positions[1:]))
    duplicate = {
        marker: count
        for marker, count in sorted(counts.items())
        if marker in expected_set and count > 1
    }
    missing = [m for m in expected_transcript if transcript_counts[m] == 0]
    pre_duplicate = {
        marker: count
        for marker, count in sorted(counts.items())
        if marker in PRE_MARKERS and count > 1
    }
    pre_missing = [m for m in PRE_MARKERS if pre_counts[m] == 0]
    return {
        "prelaunch_total": pre_total,
        "prelaunch_present": pre_present,
        "prelaunch_expected": len(PRE_MARKERS),
        "prelaunch_extra": pre_extra,
        "prelaunch_missing": pre_missing,
        "prelaunch_duplicate": pre_duplicate,
        "prelaunch_once_each": pre_total == len(PRE_MARKERS) and not pre_missing
        and not pre_duplicate,
        "transcript_total": transcript_total,
        "transcript_extra": transcript_extra,
        "transcript_missing": missing,
        "transcript_duplicate": duplicate,
        "transcript_first_seen_order_ok": first_seen == expected_transcript,
        "transcript_ordered_subset_ok": ordered_subset_ok,
        "transcript_expected_suffix_ok": bool(first_seen) and ordered_subset_ok
        and positions[-1] == len(expected_transcript) - 1
        and positions[0] == len(expected_transcript) - len(first_seen),
        "transcript_once_each": transcript_total == len(expected_transcript)
        and not missing and not duplicate,
        "first_seen_marker": first_seen[0] if first_seen else None,
        "last_seen_marker": first_seen[-1] if first_seen else None,
    }


def parse_resize_sequence(text: str) -> list[tuple[int, int]]:
    result = []
    for item in text.split(","):
        item = item.strip()
        if not item:
            continue
        if "x" not in item:
            raise SystemExit(f"resize item must be COLSxROWS: {item!r}")
        cols_s, rows_s = item.lower().split("x", 1)
        result.append((int(cols_s), int(rows_s)))
    if not result:
        raise SystemExit("--resize-sequence is empty")
    return result


def run_matrix_case(terminal: str, entries: int, binary_copy: str,
                    out_root: Path, start_width: int, start_height: int,
                    resizes: list[tuple[int, int]], draft_key: str,
                    quiet_ms: int, startup_timeout: float,
                    settle_timeout: float) -> dict:
    case_name = f"entries{entries}"
    case_dir = out_root / terminal / case_name
    case_dir.mkdir(parents=True, exist_ok=True)
    for sub in ("work", "home", "store", "plugins", "fixture-home"):
        (case_dir / sub).mkdir(exist_ok=True)
    expected = seed_store_marked(
        str(case_dir / "store"), str(case_dir / "work"), entries)
    rp.write_plugin(str(case_dir / "plugins"), "noop.luau", "return {}\n")
    driver = replay.DRIVERS[terminal](
        case_dir, start_width, start_height)
    stages = []
    error = None
    analysis_by_stage = {}
    try:
        original_launch = replay._launch_argv
        replay._launch_argv = lambda _case_dir, _cols, _rows: _matrix_launch_argv(
            case_dir, binary_copy)
        try:
            driver.start()
        finally:
            replay._launch_argv = original_launch
        replay.wait_until(
            lambda: driver.size() == (start_width, start_height),
            f"{terminal} initial geometry {start_width}x{start_height}",
            timeout=10)
        (case_dir / "GO").write_text("go\n")
        prompt_ok, last_active = _wait_matrix_prompt(driver, startup_timeout)
        if not prompt_ok:
            raise TimeoutError(
                f"composer not visible within {startup_timeout}s; "
                f"active tail: {last_active[-200:]!r}")
        settled, _ = _wait_matrix_quiet(
            driver, quiet_ms / 1000.0, settle_timeout)

        def capture_stage(stage: str, extra: dict | None = None):
            active, full, active_vt, full_vt, size = driver.capture()
            active_analysis = analyze_matrix_text(
                active.decode("utf-8", errors="replace"), expected)
            full_analysis = analyze_matrix_text(
                full.decode("utf-8", errors="replace"), expected)
            info = {
                "active": active_analysis,
                "full": full_analysis,
            }
            if extra:
                info.update(extra)
            replay._write_stage_files(
                case_dir, stage, active=active, full=full,
                active_vt=active_vt, full_vt=full_vt, size=size,
                extra={"analysis": info})
            stages.append({"stage": stage, "size": list(size), "analysis": info})
            analysis_by_stage[stage] = info
            return info

        capture_stage(
            f"01-initial-{start_width}x{start_height}",
            {"settled": settled})
        if draft_key:
            _driver_type_text(driver, draft_key)
            draft_settled, _ = _wait_matrix_quiet(
                driver, quiet_ms / 1000.0, settle_timeout)
            draft_active = _capture_active_only(driver)
            draft_visible = draft_key + ff.CURSOR in ff.stripped(draft_active) \
                or draft_key in ff.stripped(draft_active)
            capture_stage(
                f"02-draft-{start_width}x{start_height}",
                {"settled": draft_settled, "draft_visible": draft_visible})
        for index, (cols, rows) in enumerate(resizes):
            driver.resize(cols, rows)
            resize_settled, _ = _wait_matrix_quiet(
                driver, quiet_ms / 1000.0, settle_timeout)
            stage = f"{index + 3:02d}-after-resize-{cols}x{rows}"
            resize_extra = {"settled": resize_settled}
            if draft_key:
                resize_active = _capture_active_only(driver)
                stripped_active = ff.stripped(resize_active)
                resize_extra["draft_visible"] = (
                    draft_key + ff.CURSOR in stripped_active
                    or draft_key in stripped_active
                )
            capture_stage(stage, resize_extra)
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        try:
            active, full, active_vt, full_vt, size = driver.capture()
            replay._write_stage_files(
                case_dir, "99-error-state", active=active, full=full,
                active_vt=active_vt, full_vt=full_vt, size=size,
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
        "case": case_name,
        "entries": entries,
        "binary": binary_copy,
        "binary_sha256": sha256_file(binary_copy),
        "start_geometry": [start_width, start_height],
        "resize_sequence": [list(item) for item in resizes],
        "draft_key": draft_key,
        "status": "error" if error else "ok",
        "error": error,
        "stages": stages,
        "analysis_by_stage": analysis_by_stage,
        "commands": driver.command_log,
        "prelaunch_raw_bytes": (
            (case_dir / "raw.bin").stat().st_size
            if (case_dir / "raw.bin").exists() else 0),
        "expected_transcript_markers": expected,
    }
    write_json(case_dir / "metadata.json", metadata)
    return metadata


def run_matrix(args) -> int:
    binary_copy, tmp_bin, sha, should_remove = copy_binary_outside_tree(
        args.binary, args.keep_binary)
    output = Path(args.output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    requested = [x.strip() for x in args.terminals.split(",") if x.strip()]
    unknown = [name for name in requested if name not in replay.DRIVERS]
    if unknown:
        raise SystemExit(f"unknown terminal(s): {', '.join(unknown)}")
    terminals = replay.available_terminals(requested)
    if not terminals:
        raise SystemExit(
            f"no requested terminals available: {', '.join(requested)}")
    missing_terminals = [name for name in requested if name not in terminals]
    if missing_terminals:
        print(f"unavailable terminals skipped: {', '.join(missing_terminals)}",
              file=sys.stderr)
    entries = int(args.entries)
    if entries < 2 or entries % 2:
        raise SystemExit("--entries must be a positive even number")
    resizes = parse_resize_sequence(args.resize_sequence)
    if args.draft_key and len(args.draft_key) != 1:
        raise SystemExit("--draft-key must be empty or one character")
    if args.quiet_ms <= 0 or args.startup_timeout <= 0 or args.settle_timeout <= 0:
        raise SystemExit("timeouts and quiet-ms must be positive")

    env_meta = probe_environment()
    env_meta.update({
        "mode": "matrix",
        "binary_source": os.path.abspath(args.binary),
        "binary_copy": binary_copy,
        "binary_sha256": sha,
        "binary_bytes": os.path.getsize(args.binary),
        "offline_launch": (
            "env -i HOME/PATH/TERM/LANG, temp HOME/store/work/init, "
            "sandbox-exec deny network-outbound, no provider/connection"),
        "requested_terminals": requested,
        "available_terminals": terminals,
        "missing_terminals": missing_terminals,
        "options": {
            "entries": entries,
            "start_geometry": [args.start_width, args.start_height],
            "resize_sequence": [list(x) for x in resizes],
            "draft_key": args.draft_key,
            "quiet_ms": args.quiet_ms,
            "startup_timeout_s": args.startup_timeout,
            "settle_timeout_s": args.settle_timeout,
        },
        "marker_analysis": (
            "full capture counts prelaunch [PRE-NN] and seeded Mote "
            "[MOTE-U-n]/[MOTE-A-n]/[MOTE-TAIL-N] markers; duplicates, missing "
            "and first-seen order are recorded per stage"),
    })
    write_json(output / "metadata.json", env_meta)

    results = {}
    failures = []
    try:
        for terminal in terminals:
            meta = run_matrix_case(
                terminal, entries, binary_copy, output,
                args.start_width, args.start_height, resizes,
                args.draft_key, args.quiet_ms, args.startup_timeout,
                args.settle_timeout)
            results[terminal] = meta
            print(f"{terminal}/{meta['case']}: {meta['status']}", flush=True)
            if meta["error"]:
                print(f"  error: {meta['error']}", flush=True)
                failures.append(f"{terminal}: {meta['error']}")
            for stage_info in meta["stages"]:
                full = stage_info["analysis"]["full"]
                active = stage_info["analysis"]["active"]
                print(
                    f"  {stage_info['stage']}: "
                    f"pre_present={full['prelaunch_present']}/{full['prelaunch_expected']} "
                    f"pre_total={full['prelaunch_total']} "
                    f"transcript={full['transcript_total']} "
                    f"extra={full['transcript_extra']} "
                    f"missing={len(full['transcript_missing'])} "
                    f"active_transcript={active['transcript_total']}",
                    flush=True)
    finally:
        if should_remove:
            shutil.rmtree(os.path.dirname(binary_copy), ignore_errors=True)

    summary = {
        "mode": "matrix",
        "metadata_file": "metadata.json",
        "results": results,
        "failures": failures,
    }
    write_json(output / "summary.json", summary)
    print(f"summary: {output / 'summary.json'}")
    return 1 if failures else 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="mode", required=True)

    timing = sub.add_parser("timing", help="pty timing probe on release binary")
    timing.add_argument("--binary", required=True)
    timing.add_argument("--output", required=True)
    timing.add_argument("--entries", default="10,10000",
                        help="comma list of history entry counts")
    timing.add_argument("--runs", type=int, default=1)
    timing.add_argument("--width", type=int, default=80)
    timing.add_argument("--height", type=int, default=30)
    timing.add_argument("--resize", default="50,80",
                        help="comma list of widths for sequential resize stages")
    timing.add_argument("--quiet-ms", type=int, default=300)
    timing.add_argument("--timeout", type=float, default=20.0)
    timing.add_argument("--echo-timeout", type=float, default=3.0)
    timing.add_argument("--startup-timeout", type=float, default=8.0)
    timing.add_argument("--stable-timeout", type=float, default=8.0)
    timing.add_argument(
        "--require-replay", action="store_true",
        help="fail when a resize stage lacks ESC[2J/ESC[3J clear and tail replay")
    timing.add_argument("--save-raw", action="store_true")
    timing.add_argument("--keep-binary", action="store_true")

    matrix = sub.add_parser("matrix", help="isolated saved-history terminal matrix")
    matrix.add_argument("--binary", required=True)
    matrix.add_argument("--output", required=True)
    matrix.add_argument("--terminals", default="rex,tmux,wezterm")
    matrix.add_argument("--entries", default="10")
    matrix.add_argument("--start-width", type=int, default=80)
    matrix.add_argument("--start-height", type=int, default=30)
    matrix.add_argument("--resize-sequence", default="50x30,80x30")
    matrix.add_argument("--draft-key", default="Q")
    matrix.add_argument("--quiet-ms", type=int, default=300)
    matrix.add_argument("--startup-timeout", type=float, default=15.0)
    matrix.add_argument("--settle-timeout", type=float, default=12.0)
    matrix.add_argument("--keep-binary", action="store_true")

    args = parser.parse_args(argv)
    if args.mode == "timing":
        return run_timing(args)
    return run_matrix(args)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except KeyboardInterrupt:
        raise SystemExit(130)
