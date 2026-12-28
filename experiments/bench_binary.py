"""What the benchmark drivers share: the `bench` test binary and its output."""
import json
import os
import pathlib
import subprocess

ROOT = pathlib.Path(__file__).resolve().parents[1]


def build(suite="bench"):
    """Build a test suite for release and return its path, as Cargo reports it.

    Lua modules in C, which one backend uses, need the binary's Lua symbols.
    """
    mac = os.uname().sysname == "Darwin"
    flag = "-Wl,-export_dynamic" if mac else "-Wl,--export-dynamic"
    command = ["cargo", "rustc", "--release", "--locked", "--features", "bench", "--test", suite,
               "--message-format=json-render-diagnostics", "--", "-C", f"link-arg={flag}"]
    output = subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout
    built = [json.loads(line) for line in output.splitlines()]
    paths = [one["executable"] for one in built
             if one["reason"] == "compiler-artifact" and one["target"]["name"] == suite and one["executable"]]
    if len(paths) != 1:
        raise RuntimeError(f"expected one {suite} binary, got {paths}")
    return paths[0]


def seed_session(binary, store, session, directory, transcript):
    """Save a JSONL transcript as a session of Mote's default store."""
    env = dict(os.environ, MOTE_SEED_STORE=str(store), MOTE_SEED_ID=session,
               MOTE_SEED_DIRECTORY=str(directory), MOTE_SEED_TRANSCRIPT=str(transcript))
    command = [str(binary), "--ignored", "--exact", "seed_session::seed_session", "--nocapture"]
    done = subprocess.run(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    # A filter that matches no test is a success for the test runner.
    if done.returncode != 0 or "seeded " not in done.stdout:
        raise RuntimeError(f"the session was not seeded:\n{done.stdout}")


def measure(name, samples):
    """Report milliseconds as `tests/support/measure.rs` does."""
    if not samples:
        raise RuntimeError(f"{name} was not measured")
    print("MEASURE " + json.dumps({"name": name, "unit": "ms", "samples": samples}), flush=True)
