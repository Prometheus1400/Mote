#!/usr/bin/env python3
"""Run Mote's benchmarks, one at a time, and compare them with another run.

    run_benchmarks.py run {pr,nightly,stress} --out DIR [--only TEXT]
    run_benchmarks.py report DIR [--baseline DIR]

`run` builds the suites it needs, writes `results.json` and a log for each
workload, and fails when one crashes, takes too long or leaves out a result. How
long something took never fails it. `report` prints Markdown.

Every `#[ignore]`d test is named in this file; `suite_layout` checks that.
"""
import argparse
import json
import os
import pathlib
import platform
import signal
import statistics
import subprocess
import sys
import time

from bench_binary import ROOT, build

# Not run here: made for a person, or used by the drivers below.
MANUAL = ["interactive_appearance_preview"]
HELPERS = ["seed_session", "interactive_resume_probe", "provider_startup_probe"]

# A change is worth a look when it is larger than both.
NOTABLE_SHARE = 0.25
NOTABLE_MS = 0.5


def test(suite, name, expect, timeout, **env):
    """An ignored test that prints its measurements."""
    return {"name": " ".join([name, *env.values()]), "suite": suite, "env": env, "timeout": timeout,
            "args": ["{binary}", "--ignored", "--exact", name, "--nocapture"], "expect": expect}


def driver(name, script, args, expect, timeout):
    """A script that runs a probe in a pseudo terminal."""
    return {"name": name, "suite": "bench", "env": {}, "timeout": timeout, "expect": expect,
            "args": [sys.executable, "-B", str(ROOT / "experiments" / script), *args]}


def mentions(files, timeout):
    what = ["first key", "first rows", "whole walk", "keys after the walk"]
    return test("bench", "file_mentions_bench::mention_latency_on_a_large_tree",
                [f"mentions in {files} files: {one}" for one in what], timeout, MOTE_BENCH_FILES=str(files))


def window(manager, tokens=100000):
    return test("bench", "infinite_context_window_bench::window_latency",
                [f"window {manager} {tokens} tokens: {one}" for one in
                 ("first request", "later requests", "first preparation", "later preparations")],
                300, MOTE_MANAGER=manager, MOTE_WINDOW_TOKENS=str(tokens))


def infinite_context(mib, timeout):
    what = ["open", "first request", "second request", "search, then request", "recall, then request"]
    return test("bench", "infinite_context_bench::benchmark_infinite_context_resume_sizes",
                [f"infinite-context resume {mib} MiB: {one}" for one in what], timeout, MOTE_INFINITE_CONTEXT_BENCH_MIB=str(mib))


def storage(mib, timeout):
    what = ["open", "newest 10 records", "scan for the newest model", "scan for the first model",
            "scan for no model", "append", "fork"]
    expect = [f"store {name} {mib} MiB: {one}" for name in ("jsonl", "sqlite", "indexed", "bundled") for one in what]
    expect.append(f"store bundled {mib} MiB: look up the newest model")
    return test("bench", "session_resume_bench::benchmark_session_resume_sizes", expect, timeout,
                MOTE_RESUME_MIB=str(mib))


def terminal(mib, backends, timeout):
    expect = [f"terminal resume {backend} {mib} MiB: {one}"
              for backend in backends for one in ("prompt", "typed text", "newest reply")]
    expect += [f"terminal, new session: {one}" for one in ("prompt", "typed text")]
    return driver(f"terminal resume {mib} MiB", "06-session-resume/interactive/run.py",
                  ["--binary", "{binary}", "--sizes", str(mib), "--backends", *backends, "--repeat", "5"],
                  expect, timeout)


def launch(counts):
    expect = [f"launch {backend} with {count} saved sessions: {one}" for backend in ("sqlite", "jsonl")
              for count in counts for one in ("prompt", "typed text")]
    return driver("launch with saved sessions", "06-session-resume/interactive/run.py",
                  ["--binary", "{binary}", "--saved", *map(str, counts), "--backends", "sqlite", "jsonl", "--repeat", "5"],
                  expect, 600)


def stream(kib):
    """A long streamed reply, which the model sends as fast as the screen takes it, or on a clock."""
    paragraph = "one paragraph, in step" if kib <= 100 else "one paragraph, last 100 deltas"
    whole = ["prose, in step", "code block, in step", "prose, steady", "prose, steady, slow filter"]
    whole += [paragraph] if kib <= 100 else []
    expect = [f"stream {kib} KiB, {mode}: {one}" for mode in whole for one in ("total", "total per delta")]
    expect += [f"stream {kib} KiB, {mode}: a delta at the end"
               for mode in ("prose, in step", "code block, in step", paragraph)]
    expect += [f"stream {kib} KiB, {mode}: behind at the end" for mode in ("prose, steady", "prose, steady, slow filter")]
    return test("bench", "stream_preview_bench::stream_preview_cost", expect, 900,
                MOTE_STREAM_KIB=str(kib), MOTE_STREAM_REPEAT="1")


def startup():
    routes = ["scripted-empty", "scripted-warm", "chatgpt-empty", "chatgpt-warm", "go-empty", "go-warm"]
    what = ["spawn_to_first_prompt", "spawn_to_sentinel_echo", "sentinel_echo_latency"]
    expect = [f"startup {route}: {one}" for route in [*routes, "chatgpt-stalled"] for one in what]
    expect += [f"startup {route}: spawn_to_ready" for route in routes]
    return driver("startup", "03-inline-terminal-rendering/provider_probe.py", ["--runs", "10", "{binary}"],
                  expect, 900)


PR = [mentions(20000, 300), window("infinite-context"), infinite_context(10, 300)]
NIGHTLY = PR + [
    mentions(200000, 900),
    window("default"),
    infinite_context(100, 900),
    test("bench", "session_resume_bench::benchmark_session_resume_storage", [], 300),
    storage(10, 600),
    storage(100, 1800),
    terminal(10, ["sqlite", "jsonl"], 600),
    terminal(100, ["sqlite", "jsonl"], 1200),
    startup(),
    launch([0, 1000, 10000]),
    stream(10),
    stream(100),
    test("bench", "notice_replay_bench::notice_replay_cost",
         [f"replay of 512 notices: {name}" for name in ("native", "trivial notifier", "codex notifier")], 300),
    test("ui", "transcript_expansion::bench_toggle_to_finished_replay",
         [f"Ctrl+O with {records} records" for records in (100, 1000, 10000)], 300),
    test("ui", "transcript_expansion::bench_large_hidden_outputs_replay",
         [f"large hidden outputs {groups}x25 (outer)" for groups in (40, 240)], 300),
    test("ui", "terminal_controls::recall::time_reading_saved_prompts",
         [f"saved prompts of {size}: {store}" for store in ("sqlite", "jsonl")
          for size in ("1 sessions of 10000", "20 sessions of 500", "100 sessions of 20", "500 sessions of 20")], 900),
    test("ui", "looks::look_switch_cost", ["look switch after 120 turns"], 600),
    test("bench", "tool_row_bench::cost_of_a_redraw", ["redraw of 10 calls: "], 600),
]
# Needs about 10 GiB of disk under TMPDIR, 6 GiB of memory, and time.
STRESS = [infinite_context(1000, 5400), storage(1000, 7200), terminal(1000, ["sqlite"], 5400), stream(1000)]
TIERS = {"pr": PR, "nightly": NIGHTLY, "stress": STRESS}


def run_one(workload, binary, log):
    """Run a workload to its end. Returns what it measured, and what is wrong."""
    args = [one.replace("{binary}", str(binary)) for one in workload["args"]]
    env = dict(os.environ, CARGO_MANIFEST_DIR=str(ROOT), **workload["env"])
    start = time.monotonic()
    late = False
    with open(log, "wb") as output:
        child = subprocess.Popen(args, cwd=ROOT, env=env, stdin=subprocess.DEVNULL, stdout=output,
                                 stderr=subprocess.STDOUT, start_new_session=True)
        try:
            child.wait(workload["timeout"])
        except subprocess.TimeoutExpired:
            late = True
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
    seconds = time.monotonic() - start
    lines = log.read_text(errors="replace").splitlines()
    found = [json.loads(line.removeprefix("MEASURE ")) for line in lines if line.startswith("MEASURE ")]
    problems = []
    if late:
        problems.append(f"still running after {workload['timeout']} s")
    elif child.returncode != 0:
        problems.append(f"ended with {child.returncode}")
    # A filter that matches nothing is a success for the test runner.
    if "--exact" in workload["args"] and not any(line.startswith("test result: ok. 1 passed") for line in lines):
        problems.append("the test did not run and pass")
    names = [one["name"] for one in found]
    problems += [f"no result for {want!r}" for want in workload["expect"]
                 if not any(name == want or (want.endswith(": ") and name.startswith(want)) for name in names)]
    problems += [f"two results for {name!r}" for name in sorted(set(names)) if names.count(name) > 1]
    return {"name": workload["name"], "seconds": round(seconds, 1), "measurements": found, "problems": problems}


def output_of(*command):
    try:
        return subprocess.run(command, capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def environment():
    cpu = None
    if os.path.exists("/proc/cpuinfo"):
        lines = open("/proc/cpuinfo", encoding="utf-8").read().splitlines()
        cpu = next((line.split(":", 1)[1].strip() for line in lines if line.startswith("model name")), None)
    return {"rustc": output_of("rustc", "-V"), "system": f"{platform.system()} {platform.machine()}",
            "kernel": platform.release(), "cpu": cpu or platform.processor(), "cpus": os.cpu_count()}


def run(options):
    out = pathlib.Path(options.out)
    out.mkdir(parents=True, exist_ok=True)
    chosen = [one for one in TIERS[options.tier] if options.only in one["name"]]
    if not chosen:
        sys.exit(f"no workload of {options.tier} has {options.only!r} in its name")
    binaries = {suite: build(suite) for suite in sorted({one["suite"] for one in chosen})}
    results = []
    for index, workload in enumerate(chosen):
        print(f"{workload['name']} …", flush=True)
        result = run_one(workload, binaries[workload["suite"]], out / f"{index:02}.log")
        result["log"] = f"{index:02}.log"
        results.append(result)
        print("\n".join([f"  {result['seconds']} s", *(f"  FAILED: {one}" for one in result["problems"])]), flush=True)
    commit = os.environ.get("GITHUB_SHA") or output_of("git", "-C", str(ROOT), "rev-parse", "HEAD")
    whole = {"commit": commit, "tier": options.tier, "environment": environment(), "workloads": results}
    (out / "results.json").write_text(json.dumps(whole, indent=1) + "\n")
    return 1 if any(one["problems"] for one in results) else 0


def medians(results):
    return {one["name"]: (statistics.median(one["samples"]), one["samples"])
            for workload in results["workloads"] for one in workload["measurements"]}


def report(options):
    results = json.loads((pathlib.Path(options.results) / "results.json").read_text())
    path = pathlib.Path(options.baseline or "", "results.json")
    baseline = json.loads(path.read_text()) if options.baseline and path.is_file() else None
    env = results["environment"]
    lines = [f"## Benchmarks: {results['tier']}", "",
             f"Commit {results['commit']}, {env['rustc']}, {env['system']}, {env['cpu']}, {env['cpus']} CPUs.", ""]
    before = medians(baseline) if baseline else {}
    if not baseline:
        lines += ["**No baseline**, so nothing is compared.", ""]
    else:
        lines += [f"Compared with {baseline['commit']}.", ""]
        other = [key for key in ("rustc", "system", "cpu", "cpus") if baseline["environment"][key] != env[key]]
        if other:
            lines += [f"**The baseline ran with another {', '.join(other)}**, so a change may come from that.", ""]
    failed = [(one, problem) for one in results["workloads"] for problem in one["problems"]]
    if failed:
        lines += ["### Failed", ""] + [f"- {one['name']}: {problem} (`{one['log']}`)" for one, problem in failed] + [""]
    lines += ["| Measurement | Median ms | Range | Samples | Baseline | Change |", "| --- | ---: | ---: | ---: | ---: | ---: |"]
    notable = 0
    now = medians(results)
    for name, (median, samples) in now.items():
        row = [name, f"{median:.2f}", f"{min(samples):.2f}–{max(samples):.2f}", str(len(samples))]
        if name in before:
            old = before[name][0]
            share = (median - old) / old if old else 0
            changed = abs(share) > NOTABLE_SHARE and abs(median - old) > NOTABLE_MS
            notable += changed
            row += [f"{old:.2f}", f"**{share:+.0%}**" if changed else f"{share:+.0%}"]
        else:
            row += ["none", ""]
        lines.append("| " + " | ".join(row) + " |")
    missing = sorted(set(before) - set(now))
    lines += [""] + [f"- In the baseline only: {name}" for name in missing]
    if baseline:
        lines += [f"{notable} changed by more than {NOTABLE_SHARE:.0%} and {NOTABLE_MS} ms. "
                  "Shared runners vary, so look at several runs before you trust one."]
    print("\n".join(lines))
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(required=True)
    one = commands.add_parser("run")
    one.add_argument("tier", choices=TIERS)
    one.add_argument("--out", required=True)
    one.add_argument("--only", default="", help="workloads whose name has this text")
    one.set_defaults(call=run)
    one = commands.add_parser("report")
    one.add_argument("results")
    one.add_argument("--baseline")
    one.set_defaults(call=report)
    options = parser.parse_args()
    return options.call(options)


if __name__ == "__main__":
    sys.exit(main())
