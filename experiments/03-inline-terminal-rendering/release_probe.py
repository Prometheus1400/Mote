#!/usr/bin/env python3
"""Release startup probe: short vs long offline history, outside-tree binary.

For each history size (10 and 10000 entries, alternating user/assistant
records in the bundled JSONL store format — the same shape seeded by
tests/spinner_trace.rs) this copies the given binary OUTSIDE the source
tree once, then makes `--runs` launches (default 5) of that same copy,
each against a fresh isolated store/home/work tree. Reusing one copy
across runs separates the first-launch number (run 1: cold executable
and caches) from later runs; per-size summaries report run 1 apart
from the min/median/max of the rest.

Input discipline: the probe NEVER submits a prompt or a slash command.
After the composer prompt appears it types one plain sentinel key
(no Enter), then Ctrl-C (clears the draft) and Ctrl-C again (quits).
Nothing requires network: the child runs without `--connection`
(offline scripted model, no ambient credentials read) under a
whitelist-scrubbed environment (PATH, LANG/LC_ALL, TERM, and HOME /
XDG_* / TMPDIR pointed at the isolated temp tree).

Usage:
    release_probe.py [--runs N] [--timeout SECONDS]
                     [--width COLS] [--height ROWS]
                     [--entries {10,10000,all}] [--trace-dir PATH]
                     [--keep] BINARY
    release_probe.py --smoke [--timeout SECONDS] BINARY

`--smoke` is the separate trace-assertion run (short history only):
  * good widget plugin -> the stripped trace must show the widget's
    rendered line (`probe-widget renders=...`) above the composer, and
    no routine provider/session startup banner or diagnostic;
  * bad setup plugin (setup raises `probe-bad-setup`) -> the trace
    must show the warning `mote: diagnostic: ...probe-bad-setup...`
    that main prints before the terminal takes over, with no routine
    provider/session startup banner.
Plugin init uses the list-of-paths table format exercised by
tests/terminal_controls.rs (`return { "./widget.luau" }`).

Exit 0 only if every launch reached the marker, echoed the sentinel,
and exited cleanly after the second Ctrl-C without being killed
(plus, in --smoke mode, both trace assertions hold).
"""

import argparse
import importlib.util
import json
import os
import pty
import re
import shutil
import statistics
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.realpath(os.path.join(HERE, "..", ".."))

_spec = importlib.util.spec_from_file_location(
    "first_frame", os.path.join(HERE, "first_frame.py"))
ff = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ff)

Probe = ff.Probe
MARKER = ff.MARKER
CTRL_C = ff.CTRL_C
CURSOR = ff.CURSOR

# Match the borderless empty composer row (caret plus placeholder), not
# just the cursor glyph: the glyph alone can appear in replayed or plugin
# output before the prompt is ready. The composer may put a space between
# the caret and placeholder.
PROMPT_MARKER = re.compile(
    re.escape(CURSOR) + r" ?" + re.escape(ff.PLACEHOLDER))

# One distinctive ASCII key is echoed immediately next to the composer
# cursor. A longer
# sentinel can be split across redraws by startup catch-up (or spinner
# ticks), so its characters are no longer contiguous in the stripped
# trace even though each key was accepted.
SENTINEL = "Q"
# The widget line fragments across a ratatui cursor move in the
# raw trace (b'probe-widget\x1b[1;14Hrenders=1'), so after
# stripping the space can vanish: accept optional whitespace
# around "renders=" but require both pieces and a render count.
WIDGET_RE = re.compile(r"probe-widget\s*renders\s*=\s*(\d+)")
# Ratatui positions rows at column 1 with CUP (ESC[row;1H) instead of
# emitting newlines. Treat a row-start cursor move as a row boundary so
# stripped diagnostic rows remain individually recognizable.
ROW_START_RE = re.compile(rb"\x1b\[(?:\d+)?(?:;1)?[Hf]")
BAD_SETUP_TOKEN = "probe-bad-setup"
SMOKE_ENTRIES = 10

GOOD_WIDGET_LUAU = """return { setup = function()
    local renders = 0
    mote.register_view({ id = "probe", area = "above-composer", focusable = false,
        render = function(arg)
            renders = renders + 1
            return { lines = { "probe-widget renders=" .. renders } }
        end })
end }
"""

BAD_SETUP_LUAU = """return { setup = function()
    error("probe-bad-setup")
end }
"""


def seed_store(store_dir, work_dir, entries):
    """Write s1.jsonl: header + alternating user/assistant records."""
    os.makedirs(store_dir, exist_ok=True)
    os.makedirs(work_dir, exist_ok=True)
    path = os.path.join(store_dir, "s1.jsonl")
    lines = [json.dumps({"mote_header": 1, "id": "s1", "directory": work_dir},
                        separators=(",", ":"), ensure_ascii=False)]
    pos = 0
    for i in range(1, entries // 2 + 1):
        pos += 1
        lines.append(json.dumps(
            {"pos": pos, "entry": {"kind": "user", "text": f"u{i}"}},
            separators=(",", ":"), ensure_ascii=False))
        pos += 1
        text = f"seed-tail-{entries}" if pos == entries else f"a{i}"
        lines.append(json.dumps(
            {"pos": pos,
             "entry": {"kind": "assistant",
                       "reply": {"text": text, "calls": []}}},
            separators=(",", ":"), ensure_ascii=False))
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines) + "\n")
    return path


def write_plugin(plugin_dir, filename, body):
    """Plugin + init.luau in the tests/terminal_controls.rs format."""
    os.makedirs(plugin_dir, exist_ok=True)
    with open(os.path.join(plugin_dir, filename), "w",
              encoding="utf-8") as fh:
        fh.write(body)
    init_path = os.path.join(plugin_dir, "init.luau")
    with open(init_path, "w", encoding="utf-8") as fh:
        fh.write(f'return {{ "./{filename}" }}\n')
    return init_path


def diagnostic_lines(raw):
    """Return diagnostic rows, treating column-1 CUP moves as newlines."""
    positioned = ROW_START_RE.sub(b"\n", raw)
    out = []
    for line in ff.stripped(positioned).splitlines():
        s = line.strip()
        if s.startswith(("mote: diagnostic:",
                         "mote: command diagnostic:")):
            out.append(s)
    return out


def scrubbed_env(tmp):
    """Whitelist environment: no credentials or ambient config."""
    for rel in ("home", "xdg-data", "xdg-config"):
        os.makedirs(os.path.join(tmp, rel), exist_ok=True)
    env = {}
    for key in ("PATH", "LANG", "LC_ALL"):
        if key in os.environ:
            env[key] = os.environ[key]
    env["HOME"] = os.path.join(tmp, "home")
    env["XDG_DATA_HOME"] = os.path.join(tmp, "xdg-data")
    env["XDG_CONFIG_HOME"] = os.path.join(tmp, "xdg-config")
    env["TMPDIR"] = tmp
    env["TERM"] = "xterm-256color"
    return env


def wait_prompt_ready(probe, timeout):
    """Wait for the real empty composer row (caret + placeholder) in the
    ANSI-stripped output."""
    end = time.monotonic() + timeout
    while True:
        if PROMPT_MARKER.search(ff.stripped(bytes(probe.buffer))):
            return True
        remaining = end - time.monotonic()
        if remaining <= 0:
            return False
        probe.pump(min(0.05, remaining))


def wait_sentinel_echo(probe, from_at, timeout=3.0):
    """The typed key echoes directly before the composer cursor.

    Require that adjacent key+cursor pair in output produced after typing
    so unrelated text cannot satisfy the check. ANSI stripping removes
    style changes ratatui emits between the two cells.
    """
    needle = SENTINEL + CURSOR
    end = time.monotonic() + timeout
    while True:
        text = ff.stripped(bytes(probe.buffer[from_at:]))
        if needle in text:
            return True
        remaining = end - time.monotonic()
        if remaining <= 0:
            return False
        probe.pump(min(0.05, remaining))


def run_one(binary_copy, tmp, entries, width, height, timeout,
            trace_dir, plugin_kind, label):
    """Launch once: measure to first marker, type sentinel, Ctrl-C x2."""
    store = os.path.join(tmp, "store")
    work = os.path.join(tmp, "work")
    seed_store(store, work, entries)
    if plugin_kind == "bad":
        init = write_plugin(os.path.join(tmp, "plugins"),
                            "bad_setup.luau", BAD_SETUP_LUAU)
    else:
        init = write_plugin(os.path.join(tmp, "plugins"),
                            "probe_widget.luau", GOOD_WIDGET_LUAU)
    env = scrubbed_env(tmp)
    args = [binary_copy, "--session", "s1", "--store", store,
            "--dir", work, "--init", init, "--home", os.path.join(tmp, "home")]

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
    result = {"label": label, "entries": entries, "plugin": plugin_kind,
              "spawn_to_first_marker_ms": None,
              "spawn_to_sentinel_echo_ms": None,
              "sentinel_echoed": False,
              "widget_visible": False, "bad_setup_seen": False,
              "routine_banners": [], "diagnostics": [],
              "failures": [], "killed": False,
              "exit_status": None, "trace_bytes": 0}
    status = None
    killed = False
    try:
        if wait_prompt_ready(probe, timeout):
            result["spawn_to_first_marker_ms"] = round(
                (time.monotonic() - t0) * 1000, 1)
        else:
            result["failures"].append("editable prompt marker never appeared")

        if result["spawn_to_first_marker_ms"] is not None:
            # Plain sentinel only: typed, never submitted (no Enter,
            # no slash commands). Then Ctrl-C clears, Ctrl-C quits.
            from_at = len(probe.buffer)
            os.write(master, SENTINEL.encode("utf-8"))
            result["sentinel_echoed"] = wait_sentinel_echo(probe, from_at)
            if result["sentinel_echoed"]:
                result["spawn_to_sentinel_echo_ms"] = round(
                    (time.monotonic() - t0) * 1000, 1)
            else:
                result["failures"].append("sentinel was not echoed")
            os.write(master, CTRL_C)
            probe.wait_for_cleared(3.0, len(probe.buffer))
            if not probe.eof:
                os.write(master, CTRL_C)
            probe.wait_eof(5.0)
            status = ff.reap(pid, 3.0)
            if status is None:
                result["failures"].append("child did not exit after Ctrl-C")
                killed = True
                ff.kill_and_reap(pid, probe)
                status = ff.reap(pid, 0.5)
        else:
            killed = True
            ff.kill_and_reap(pid, probe)
    finally:
        # Trace assertions read the full stripped capture, including
        # the pre-terminal stderr diagnostics.
        text = ff.stripped(bytes(probe.buffer))
        result["trace_bytes"] = len(probe.buffer)
        result["widget_visible"] = WIDGET_RE.search(text) is not None
        result["bad_setup_seen"] = BAD_SETUP_TOKEN in text
        result["routine_banners"] = ff.routine_banner_lines(text)
        if result["routine_banners"]:
            result["failures"].append(
                "routine startup banner visible: "
                + ", ".join(result["routine_banners"]))
        result["diagnostics"] = diagnostic_lines(bytes(probe.buffer))
        if (result["failures"] or label.startswith("smoke")) and trace_dir:
            os.makedirs(trace_dir, exist_ok=True)
            trace_path = os.path.join(
                trace_dir, f"release-probe-{label}.bin")
            with open(trace_path, "wb") as fh:
                fh.write(bytes(probe.buffer))
            result["trace"] = trace_path
        if status is None:
            try:
                done, status = os.waitpid(pid, os.WNOHANG)
                if done == 0:
                    ff.kill_and_reap(pid, probe)
            except ChildProcessError:
                pass
        try:
            os.close(master)
        except OSError:
            pass
    result["killed"] = killed
    result["exit_status"] = status
    return result


def print_result(res):
    print(f"run: {res['label']} entries={res['entries']} plugin={res['plugin']}")
    print(f"spawn_to_first_marker_ms: {res['spawn_to_first_marker_ms']}")
    print(f"spawn_to_sentinel_echo_ms: {res['spawn_to_sentinel_echo_ms']}")
    print(f"sentinel_echoed: {res['sentinel_echoed']}")
    print(f"widget_visible: {res['widget_visible']}")
    print(f"bad_setup_seen: {res['bad_setup_seen']}")
    print(f"routine_banners: {res['routine_banners']}")
    print(f"diagnostics: {' | '.join(res['diagnostics'])}")
    print(f"child_killed: {res['killed']}")
    print(f"exit_status: {res['exit_status']}")
    print(f"trace_bytes: {res['trace_bytes']}")
    if "trace" in res:
        print(f"trace: {res['trace']}")
    for failure in res["failures"]:
        print(f"failure: {failure}")


def summarize(label, results):
    """First launch apart from the rest; all values named explicitly."""
    times = [r["spawn_to_first_marker_ms"] for r in results
             if r["spawn_to_first_marker_ms"] is not None]
    rest = times[1:]
    print(f"summary[{label}]: runs={len(results)} measured={len(times)} "
          f"values_ms={times}")
    if times:
        print(f"summary[{label}]: first_run_ms={times[0]}")
    if rest:
        print(f"summary[{label}]: subsequent_min_ms={min(rest)} "
              f"subsequent_median_ms={statistics.median(rest)} "
              f"subsequent_max_ms={max(rest)}")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runs", type=int, default=5,
                        help="launches per history size, reusing one "
                             "copied binary (default 5)")
    parser.add_argument("--timeout", type=float, default=30.0,
                        help="marker budget per run in seconds (default 30)")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=30)
    parser.add_argument("--entries", default="all",
                        choices=["10", "10000", "all"],
                        help="history sizes to measure (default all)")
    parser.add_argument("--trace-dir", default=None,
                        help="write raw traces here on failure "
                             "(default: $TMPDIR/mote-release-probe-traces)")
    parser.add_argument("--keep", action="store_true",
                        help="keep temp trees (copied binary, seeds, traces)")
    parser.add_argument("--smoke", action="store_true",
                        help="separate trace-assertion smoke instead of "
                             "measurement runs (see module docstring)")
    parser.add_argument("binary", help="absolute path to the binary to run")
    opts = parser.parse_args(argv)
    if opts.runs < 1:
        print("error: --runs must be >= 1", file=sys.stderr)
        return 2

    binary = os.path.abspath(opts.binary)
    if not os.path.isfile(binary) or not os.access(binary, os.X_OK):
        print(f"error: binary not executable: {binary}", file=sys.stderr)
        return 2
    trace_dir = opts.trace_dir or os.path.join(
        tempfile.gettempdir(), "mote-release-probe-traces")

    failures = []
    tmp_root = tempfile.mkdtemp(prefix="mote-release-probe-")
    try:
        # One copy, outside the source tree, reused by every launch.
        copy_dir = os.path.join(tmp_root, "bin")
        os.makedirs(copy_dir)
        binary_copy = os.path.join(copy_dir, "mote")
        shutil.copy2(binary, binary_copy)
        os.chmod(binary_copy, 0o755)
        real_copy = os.path.realpath(binary_copy)
        if real_copy == REPO_ROOT or real_copy.startswith(REPO_ROOT + os.sep):
            print("error: binary copy must live outside the source tree",
                  file=sys.stderr)
            return 2
        print(f"binary_copy: {binary_copy}")

        if opts.smoke:
            smoke = {}
            for kind in ("good", "bad"):
                tmp = os.path.join(tmp_root, f"smoke-{kind}")
                os.makedirs(tmp, exist_ok=True)
                res = run_one(binary_copy, tmp, SMOKE_ENTRIES, opts.width,
                              opts.height, opts.timeout, trace_dir,
                              kind, f"smoke-{kind}")
                smoke[kind] = res
                print_result(res)
                failures.extend(f"smoke-{kind}: {f}"
                                for f in res["failures"])
            good = smoke["good"]
            if not good["widget_visible"]:
                failures.append(
                    "smoke-good: widget line not visible in trace")
            if good["diagnostics"] or good["bad_setup_seen"]:
                failures.append(
                    "smoke-good: unexpected diagnostic lines "
                    f"{good['diagnostics']}")
            if good["routine_banners"]:
                failures.append(
                    "smoke-good: routine startup banner visible")
            bad = smoke["bad"]
            if not bad["bad_setup_seen"] or not any(
                    BAD_SETUP_TOKEN in d for d in bad["diagnostics"]):
                failures.append(
                    "smoke-bad: no mote diagnostic line carrying "
                    "probe-bad-setup in trace")
            if bad["routine_banners"]:
                failures.append(
                    "smoke-bad: routine startup banner visible")
            for failure in failures:
                print(f"failure: {failure}")
            print(f"temp_root: {tmp_root}{' (kept)' if opts.keep else ''}")
            return 1 if failures else 0

        sizes = [10, 10000] if opts.entries == "all" else [int(opts.entries)]
        for entries in sizes:
            results = []
            for i in range(opts.runs):
                label = f"e{entries}-r{i + 1}"
                tmp = os.path.join(tmp_root, label)
                os.makedirs(tmp, exist_ok=True)
                res = run_one(binary_copy, tmp, entries, opts.width,
                              opts.height, opts.timeout, trace_dir,
                              "good", label)
                results.append(res)
                print_result(res)
                failures.extend(f"{label}: {f}" for f in res["failures"])
            summarize(f"entries={entries}", results)
        for failure in failures:
            print(f"failure: {failure}")
        print(f"temp_root: {tmp_root}{' (kept)' if opts.keep else ''}")
        return 1 if failures else 0
    finally:
        if not opts.keep:
            shutil.rmtree(tmp_root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
