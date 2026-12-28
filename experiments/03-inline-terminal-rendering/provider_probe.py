#!/usr/bin/env python3
"""Offline PTY startup probe for scripted, ChatGPT and OpenCode Go routes.

Build the release test executable first:

    cargo test --release --locked --features bench --test bench --no-run

Then run this probe with the executable (or let it find the newest
`target/release/deps/bench-*` binary):

    provider_probe.py [--runs N] [--smoke] PATH_TO_BENCH

For every scenario (`scripted`, `chatgpt`, `opencode-go` with empty and
warm provider caches, plus stalled ChatGPT discovery) the probe makes a
fresh binary copy outside the source tree, then makes `--runs` launches in
fresh isolated trees against that scenario copy. Each child runs the real
release test executable with
`--ignored --exact provider_startup::provider_startup_probe --nocapture`, real `Runtime` + injected
offline auth/discovery/transport fixtures, real `PersistentHeadless`, and
the real terminal on a PTY. No production credential, network client,
ambient API key, or model request is reachable; any attempted provider
request fails the test.

Measurements are separate:
  * spawn -> first editable prompt marker;
  * spawn -> typed sentinel echo (and typing -> echo latency);
  * spawn -> readiness timestamp marker file, written by the Rust probe
    when fixture ChatGPT discovery succeeds or local Go/scripted route
    preparation completes. Stalled ChatGPT discovery never writes it.
No prompt is submitted: after the prompt appears the probe types one plain
sentinel, Ctrl-C clears it, and Ctrl-C quits. First launch (fresh process
against the scenario's fresh binary copy) is reported apart from repeated
launches for every scenario/cache pair.

Usage:
    provider_probe.py [--runs N] [--timeout SECONDS] [--width COLS]
                      [--height ROWS] [--entries N] [--trace-dir PATH]
                      [--keep] [BINARY]
    provider_probe.py --smoke [--timeout SECONDS] [BINARY]

`--smoke` runs two isolated launches per scenario and additionally checks
fresh-editor prompt and readiness expectations, and that routine
provider/session startup banners are absent from the stripped traces.
Warnings and diagnostics remain allowed.
"""

import argparse
import glob
import hashlib
import importlib.util
import json
import os
import platform
import pty
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.realpath(os.path.join(HERE, "..", ".."))
TEST_NAME = "provider_startup::provider_startup_probe"


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ff = load_module("first_frame", os.path.join(HERE, "first_frame.py"))
rp = load_module("release_probe", os.path.join(HERE, "release_probe.py"))

bench = load_module("bench_binary", os.path.join(HERE, "..", "bench_binary.py"))

Probe = ff.Probe
CTRL_C = ff.CTRL_C
SENTINEL = rp.SENTINEL
TARGET_MS = 50.0

SCENARIOS = [
    {
        "name": "scripted-empty",
        "route": "scripted",
        "cache": "empty",
        "stalled": False,
    },
    {
        "name": "scripted-warm",
        "route": "scripted",
        "cache": "warm",
        "stalled": False,
    },
    {
        "name": "chatgpt-empty",
        "route": "chatgpt",
        "cache": "empty",
        "stalled": False,
    },
    {
        "name": "chatgpt-warm",
        "route": "chatgpt",
        "cache": "warm",
        "stalled": False,
    },
    {
        "name": "go-empty",
        "route": "opencode-go",
        "cache": "empty",
        "stalled": False,
    },
    {
        "name": "go-warm",
        "route": "opencode-go",
        "cache": "warm",
        "stalled": False,
    },
    {
        "name": "chatgpt-stalled",
        "route": "chatgpt",
        "cache": "empty",
        "stalled": True,
    },
]


def write_private_json(path, value):
    data = json.dumps(value, indent=2, sort_keys=True).encode("utf-8") + b"\n"
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "wb") as fh:
        fh.write(data)
    os.chmod(path, 0o600)


def seed_provider_fixture(settings_dir, cache_mode):
    """Seed private provider settings/cache; empty leaves both absent."""
    os.makedirs(settings_dir, exist_ok=True)
    os.chmod(settings_dir, 0o700)
    if cache_mode != "warm":
        return
    chatgpt_key = {
        "connection": "chatgpt",
        "account": "probe-account",
        "model": "probe-model",
    }
    go_key = {
        "connection": "opencode-go",
        "account": None,
        "model": "deepseek-v4.1-flash",
    }
    settings = {
        "default_model": chatgpt_key,
        "preferred": [chatgpt_key, go_key],
        "sessions": [],
    }
    cache = {
        "catalogs": [
            {
                "connection": "chatgpt",
                "account": "probe-account",
                "provider": "openai",
                "account_label": "Probe Account",
                "available": True,
                "models": ["probe-model"],
            },
            {
                "connection": "opencode-go",
                "account": None,
                "provider": "opencode-go",
                "account_label": None,
                "available": True,
                "models": ["deepseek-v4.1-flash"],
            },
        ]
    }
    write_private_json(os.path.join(settings_dir, "settings.json"), settings)
    write_private_json(os.path.join(settings_dir, "models-cache.json"), cache)


def read_ready_marker(path):
    if not os.path.exists(path):
        return None
    try:
        raw = open(path, "r", encoding="utf-8").read().strip()
        return int(raw)
    except (OSError, ValueError) as exc:
        raise RuntimeError(f"invalid readiness marker {path}: {exc}")


def wait_eof_and_reap(pid, probe, timeout):
    probe.wait_eof(timeout)
    status = ff.reap(pid, 3.0)
    if status is None:
        return None, True
    return status, False


def exit_code_of(status):
    if status is None:
        return None
    if os.WIFEXITED(status):
        return os.WEXITSTATUS(status)
    if os.WIFSIGNALED(status):
        return -os.WTERMSIG(status)
    return None


def run_one(seeder, binary_copy, tmp, scene, width, height, timeout,
            trace_dir, entries, label):
    store = os.path.join(tmp, "store")
    work = os.path.join(tmp, "work")
    settings = os.path.join(tmp, "settings")
    ready_file = os.path.join(tmp, "ready.ns")
    # Not with the copy, whose first launch is measured.
    transcript = rp.seed_store(store, work, entries)
    bench.seed_session(seeder, store, "s1", work, transcript)
    os.unlink(transcript)
    seed_provider_fixture(settings, scene["cache"])
    env = rp.scrubbed_env(tmp)
    env["MOTE_PROBE_ROOT"] = tmp
    env["MOTE_PROBE_SCENARIO"] = scene["route"]
    env["MOTE_PROBE_CACHE"] = scene["cache"]
    env["MOTE_PROBE_READY_FILE"] = ready_file
    if scene["stalled"]:
        env["MOTE_PROBE_STALL"] = "1"
    args = [binary_copy, "--ignored", "--exact", TEST_NAME, "--nocapture"]

    result = {
        "label": label,
        "scenario": scene["name"],
        "route": scene["route"],
        "cache": scene["cache"],
        "stalled": scene["stalled"],
        "entries": entries,
        "plugins": "bundled defaults (no init.lua)",
        "spawn_to_first_prompt_ms": None,
        "spawn_to_sentinel_echo_ms": None,
        "sentinel_echo_latency_ms": None,
        "spawn_to_ready_ms": None,
        "ready_marker_present": False,
        "prompt_seen": False,
        "sentinel_echoed": False,
        "routine_banners": [],
        "banners_absent": False,
        "exit_code": None,
        "killed": False,
        "trace_bytes": 0,
        "failures": [],
    }
    spawn_wall_ns = time.time_ns()
    t0 = time.monotonic_ns()
    pid, master = pty.fork()
    if pid == 0:
        try:
            ff.set_winsize_child(height, width)
            os.chdir(work)
            os.execve(binary_copy, args, env)
        except BaseException:
            os._exit(127)
    probe = Probe(master)
    status = None
    killed = False
    try:
        if rp.wait_prompt_ready(probe, timeout):
            t_prompt = time.monotonic_ns()
            result["prompt_seen"] = True
            result["spawn_to_first_prompt_ms"] = round(
                (t_prompt - t0) / 1_000_000.0, 1)
            echo_from = len(probe.buffer)
            typed_at = time.monotonic_ns()
            os.write(master, SENTINEL.encode("utf-8"))
            echoed = rp.wait_sentinel_echo(probe, echo_from, timeout=3.0)
            t_echo = time.monotonic_ns()
            result["sentinel_echoed"] = echoed
            if echoed:
                result["spawn_to_sentinel_echo_ms"] = round(
                    (t_echo - t0) / 1_000_000.0, 1)
                result["sentinel_echo_latency_ms"] = round(
                    (t_echo - typed_at) / 1_000_000.0, 1)
            else:
                result["failures"].append("sentinel was not echoed")

            clear_from = len(probe.buffer)
            os.write(master, CTRL_C)
            probe.wait_for_cleared(3.0, clear_from)
            if not probe.eof:
                os.write(master, CTRL_C)
            status, killed = wait_eof_and_reap(pid, probe, timeout)
            if status is None:
                result["failures"].append("child did not exit after Ctrl-C")
            elif killed:
                result["failures"].append("child was still running after Ctrl-C")
        else:
            result["failures"].append("editable prompt marker never appeared")
            killed = True
            ff.kill_and_reap(pid, probe)
    finally:
        text = ff.stripped(bytes(probe.buffer))
        result["trace_bytes"] = len(probe.buffer)
        result["routine_banners"] = ff.routine_banner_lines(text)
        result["banners_absent"] = not result["routine_banners"]
        if not result["banners_absent"]:
            result["failures"].append(
                "routine startup banner visible: "
                + ", ".join(result["routine_banners"]))
        try:
            result["ready_marker_present"] = os.path.exists(ready_file)
            if result["ready_marker_present"]:
                marker_ns = read_ready_marker(ready_file)
                result["spawn_to_ready_ms"] = round(
                    (marker_ns - spawn_wall_ns) / 1_000_000.0, 1)
        except RuntimeError as exc:
            result["failures"].append(str(exc))
        if scene["stalled"]:
            if result["ready_marker_present"]:
                result["failures"].append(
                    "stalled discovery unexpectedly wrote readiness marker")
        elif not result["ready_marker_present"]:
            result["failures"].append("readiness marker was not written")

        result["killed"] = killed
        result["exit_code"] = exit_code_of(status)
        if result["exit_code"] not in (None, 0):
            result["failures"].append(
                f"child test executable exited with {result['exit_code']}")
        if result["exit_code"] is None and status is not None:
            result["failures"].append(
                f"child terminated abnormally status={status}")
        if result["failures"] or result["label"].startswith("smoke"):
            if trace_dir:
                os.makedirs(trace_dir, exist_ok=True)
                trace_path = os.path.join(
                    trace_dir, f"provider-probe-{label}.bin")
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
    return result


def print_result(res):
    print(
        f"run: {res['label']} route={res['route']} cache={res['cache']} "
        f"stalled={res['stalled']} entries={res['entries']}")
    print(f"spawn_to_first_prompt_ms: {res['spawn_to_first_prompt_ms']}")
    print(f"spawn_to_sentinel_echo_ms: {res['spawn_to_sentinel_echo_ms']}")
    print(f"sentinel_echo_latency_ms: {res['sentinel_echo_latency_ms']}")
    print(f"spawn_to_ready_ms: {res['spawn_to_ready_ms']}")
    print(f"sentinel_echoed: {res['sentinel_echoed']}")
    print(f"routine_banners: {res['routine_banners']}")
    print(f"banners_absent: {res['banners_absent']}")
    print(f"exit_code: {res['exit_code']}")
    print(f"killed: {res['killed']}")
    print(f"trace_bytes: {res['trace_bytes']}")
    if "trace" in res:
        print(f"trace: {res['trace']}")
    for failure in res["failures"]:
        print(f"failure: {failure}")


def summarize(label, results, key):
    values = [r[key] for r in results if r[key] is not None]
    print(f"summary[{label}] {key}: runs={len(results)} "
          f"measured={len(values)} values_ms={values}")
    if not values:
        return
    print(f"summary[{label}] {key}: first_run_ms={values[0]}")
    rest = values[1:]
    if rest:
        print(f"summary[{label}] {key}: repeated_min_ms={min(rest)} "
              f"repeated_median_ms={statistics.median(rest)} "
              f"repeated_max_ms={max(rest)}")


def find_default_binary():
    deps = os.path.join(REPO_ROOT, "target", "release", "deps")
    candidates = []
    for path in glob.glob(os.path.join(deps, "bench-*")):
        if os.path.isfile(path) and os.access(path, os.X_OK) and not path.endswith(".d"):
            candidates.append(path)
    if not candidates:
        return None
    return max(candidates, key=os.path.getmtime)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def command_version(command):
    try:
        out = subprocess.check_output(
            [command, "--version"], stderr=subprocess.STDOUT, text=True)
        return out.strip().splitlines()[0]
    except (OSError, subprocess.CalledProcessError):
        return "unavailable"


def cpu_model(uname):
    if sys.platform == "darwin":
        try:
            out = subprocess.check_output(
                ["sysctl", "-n", "machdep.cpu.brand_string"],
                stderr=subprocess.DEVNULL, text=True).strip()
            if out:
                return out
        except (OSError, subprocess.CalledProcessError):
            pass
    elif sys.platform.startswith("linux"):
        try:
            with open("/proc/cpuinfo", "r", encoding="utf-8") as fh:
                for line in fh:
                    if line.startswith("model name"):
                        return line.split(":", 1)[1].strip()
        except OSError:
            pass
    return platform.processor() or uname.machine


def report_environment(binary, tmp_root, width, height, entries, runs):
    uname = platform.uname()
    print(f"probe: offline provider startup (Phase 7E), target <{TARGET_MS:g} ms")
    print(f"binary_source: {binary}")
    print(f"binary_copy: {os.path.join(tmp_root, '<scenario>', 'bin', 'provider_startup')} "
          "(fresh copy per scenario; repeated runs reuse that copy)")
    print(f"build: sha256={sha256_file(binary)} size={os.path.getsize(binary)} "
          f"mtime={time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(os.path.getmtime(binary)))}")
    print(f"build_toolchain: {command_version('rustc')}; {command_version('cargo')}")
    print(f"host: {platform.system()} {platform.release()} {uname.machine} "
          f"cpu={cpu_model(uname)}; cpu_count={os.cpu_count()}")
    print(f"python: {sys.version.split()[0]}")
    print(f"terminal: real PTY pty.fork + crossterm/ratatui; TERM=xterm-256color; "
          f"size={width}x{height}")
    print(f"history_entries: {entries}")
    print("plugins: bundled defaults (no init.lua)")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runs", type=int, default=5,
                        help="isolated launches per scenario (default 5)")
    parser.add_argument("--timeout", type=float, default=30.0,
                        help="prompt/marker budget per run in seconds (default 30)")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=30)
    parser.add_argument("--entries", type=int, default=10,
                        help="seeded session history entries (default 10)")
    parser.add_argument("--trace-dir", default=None,
                        help="write raw traces here on failure/smoke "
                             "(default: $TMPDIR/mote-provider-probe-traces)")
    parser.add_argument("--keep", action="store_true",
                        help="keep temp trees")
    parser.add_argument("--smoke", action="store_true",
                        help="run two isolated launches per scenario and "
                             "assert trace/readiness expectations")
    parser.add_argument("binary", nargs="?",
                        help="release bench test executable "
                             "(default: newest target/release/deps/bench-*)")
    opts = parser.parse_args(argv)
    if opts.entries < 0:
        print("error: --entries must be >= 0", file=sys.stderr)
        return 2
    if opts.smoke:
        opts.runs = 2
    if opts.runs < 1:
        print("error: --runs must be >= 1", file=sys.stderr)
        return 2

    binary = os.path.abspath(opts.binary or find_default_binary() or "")
    if not binary or not os.path.isfile(binary) or not os.access(binary, os.X_OK):
        print(f"error: test executable not found/executable: {binary or '(auto)'}",
              file=sys.stderr)
        print("build it with: cargo test --release --locked --features bench --test bench --no-run",
              file=sys.stderr)
        return 2
    trace_dir = opts.trace_dir or os.path.join(
        tempfile.gettempdir(), "mote-provider-probe-traces")

    failures = []
    tmp_root = tempfile.mkdtemp(prefix="mote-provider-probe-")
    try:
        report_environment(binary, tmp_root, opts.width, opts.height,
                           opts.entries, opts.runs)

        for scene in SCENARIOS:
            scene_root = os.path.join(tmp_root, scene["name"])
            copy_dir = os.path.join(scene_root, "bin")
            os.makedirs(copy_dir)
            binary_copy = os.path.join(copy_dir, "provider_startup")
            shutil.copy2(binary, binary_copy)
            os.chmod(binary_copy, 0o755)
            real_copy = os.path.realpath(binary_copy)
            if real_copy == REPO_ROOT or real_copy.startswith(REPO_ROOT + os.sep):
                print("error: binary copy must live outside the source tree",
                      file=sys.stderr)
                return 2
            results = []
            for i in range(opts.runs):
                label = f"{scene['name']}-r{i + 1}"
                tmp = os.path.join(scene_root, f"r{i + 1}")
                os.makedirs(tmp)
                res = run_one(binary, binary_copy, tmp, scene, opts.width,
                              opts.height, opts.timeout, trace_dir,
                              opts.entries, label)
                results.append(res)
                print_result(res)
                failures.extend(f"{label}: {f}" for f in res["failures"])
                if opts.smoke:
                    # Smoke checks every trace condition explicitly.
                    if not res["prompt_seen"]:
                        failures.append(f"{label}: smoke missing prompt")
                    if not res["banners_absent"]:
                        failures.append(
                            f"{label}: smoke saw routine startup banner")
                    if scene["stalled"] and res["ready_marker_present"]:
                        failures.append(
                            f"{label}: smoke stalled discovery marked ready")
                    if not scene["stalled"] and not res["ready_marker_present"]:
                        failures.append(f"{label}: smoke missing readiness marker")
            for metric in ("spawn_to_first_prompt_ms",
                           "spawn_to_sentinel_echo_ms",
                           "spawn_to_ready_ms",
                           "sentinel_echo_latency_ms"):
                summarize(scene["name"], results, metric)
                measured = [r[metric] for r in results if r[metric] is not None]
                # A stalled discovery never becomes ready.
                if measured:
                    bench.measure(f"startup {scene['name']}: {metric.removesuffix('_ms')}", measured)
        for failure in failures:
            print(f"failure: {failure}")
        print(f"temp_root: {tmp_root}{' (kept)' if opts.keep else ''}")
        return 1 if failures else 0
    finally:
        if not opts.keep:
            shutil.rmtree(tmp_root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
