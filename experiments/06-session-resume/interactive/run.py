#!/usr/bin/env python3
"""Build and run the ignored offline interactive-resume probe under a PTY."""
import argparse
import fcntl
import json
import os
import pathlib
import pty
import re
import select
import sqlite3
import struct
import subprocess
import tempfile
import termios
import time

ROOT = pathlib.Path(__file__).resolve().parents[3]
TEST = ROOT / "tests/sqlite_native/lsqlite3.c"
BUNDLED = ROOT / "bundled/store"
TOKEN = "Q7"
MARKER = "RECENT_TRANSCRIPT_BENCH_MARKER"
KINDS = ("user", "tool_call", "tool", "assistant", "user", "assistant")


def distribution(n):
    for size, weight in ((1024, 55), (2048, 25), (10240, 15), (32768, 5)):
        if n <= weight:
            return size
        n -= weight
    return 1024


def entry(pos, kind, size, exchange, marker=False):
    text = (MARKER if marker else "") + "x" * max(0, size - 80)
    if kind == "user":
        value = {"kind": "user", "text": text}
    elif kind == "tool_call":
        value = {"kind": "assistant", "reply": {"text": "", "calls": [{"id": f"c{exchange}", "name": "fixture", "args": text}]}}
    elif kind == "tool":
        value = {"kind": "tool", "outcome": {"id": f"c{exchange}", "status": "succeeded", "content": text}}
    elif kind == "assistant":
        value = {"kind": "assistant", "reply": {"text": text, "calls": []}}
    else:
        value = {"kind": "extension", "owner": "provider.management", "entry_kind": "model_selection", "payload": {"model": f"fixture-model-{exchange}", "text": text}}
    return {"pos": pos, "entry": value}


def schema(db):
    source = (BUNDLED / "sqlite.lua").read_text()
    statements = re.findall(r"\{sql=\[\[(.*?)\]\]\}", source, re.DOTALL)
    statements += [s.replace("\\'", "'") for s in re.findall(r"\{sql='(.*?)'\}", source, re.DOTALL)]
    if not statements:
        raise RuntimeError("could not extract bundled SQLite schema")
    for statement in statements:
        db.execute(statement)


def seed(root, backend, target):
    (root / "store").mkdir()
    (root / "work").mkdir()
    (root / "home").mkdir()
    target_bytes = target * 1024 * 1024
    exchanges = max(1, (target_bytes + 6 * 4761 - 1) // (6 * 4761))
    directory = str((root / "work").resolve())
    jsonpath = root / "store/bench.jsonl"
    dbpath = root / "store/sessions.sqlite3"
    stream = None
    db = None
    if backend == "jsonl":
        stream = jsonpath.open("wb")
        stream.write((json.dumps({"mote_header": 1, "id": "bench", "directory": directory}, separators=(",", ":")) + "\n").encode())
        init = root / "init.lua"
        init.write_text("return {{name='bundled.store',opts={backend='jsonl'}}}\n")
    else:
        db = sqlite3.connect(dbpath)
        if backend == "sqlite-example":
            db.executescript("CREATE TABLE mote_sessions(id TEXT PRIMARY KEY NOT NULL,directory TEXT NOT NULL,parent TEXT,forked_through INTEGER,confirmed INTEGER NOT NULL); CREATE TABLE mote_records(session_id TEXT NOT NULL REFERENCES mote_sessions(id),pos INTEGER NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(session_id,pos));")
        else:
            schema(db)
    count = 0
    batch = []
    n = 0
    for exchange in range(1, exchanges + 1):
        for j, kind in enumerate(KINDS):
            n += 1
            row = entry(count + 1, kind, distribution((n - 1) % 100 + 1), exchange, marker=(exchange == exchanges and j == 5))
            encoded = json.dumps(row, separators=(",", ":"), ensure_ascii=False)
            if stream:
                stream.write((encoded + "\n").encode())
            else:
                batch.append((row, encoded))
            count += 1
        if exchange % 257 == 0:
            row = entry(count + 1, "extension", 128, exchange)
            encoded = json.dumps(row, separators=(",", ":"))
            if stream:
                stream.write((encoded + "\n").encode())
            else:
                batch.append((row, encoded))
            count += 1
    if stream:
        stream.close()
        actual = jsonpath.stat().st_size
    else:
        if backend == "sqlite-example":
            db.execute("INSERT INTO mote_sessions VALUES(?,?,?,?,?)", ("bench", directory, None, None, count))
            db.executemany("INSERT INTO mote_records VALUES(?,?,?)", [("bench", row["pos"], encoded) for row, encoded in batch])
        else:
            db.execute("INSERT INTO sessions VALUES(?,?,?,?,?)", ("bench", directory, None, None, count))
        rows = []
        exts = []
        keys = []
        for row, encoded in batch:
            e = row["entry"]
            kind = e["kind"]
            if kind == "assistant":
                calls = [call["id"] for call in e.get("reply", {}).get("calls", [])]
                metadata = {"kind": "assistant", "calls": calls}
            elif kind == "tool":
                metadata = {"kind": "tool"}
                if e.get("outcome", {}).get("id") is not None:
                    metadata["outcome_id"] = e["outcome"]["id"]
            else:
                metadata = {"kind": kind}
            rows.append(("bench", row["pos"], encoded, json.dumps(metadata, separators=(",", ":"))))
            if kind == "extension":
                for key in e["payload"]:
                    keys.append(("bench", row["pos"], e["owner"], key))
        if backend != "sqlite-example":
            db.executemany("INSERT INTO records VALUES(?,?,?,?)", rows)
            db.executemany("INSERT INTO extension_keys VALUES(?,?,?,?)", keys)
        db.commit()
        db.close()
        init = root / "init.lua"
        if backend == "sqlite-example":
            module = root / "modules"
            module.mkdir()
            out = module / "lsqlite3.so"
            if os.uname().sysname == "Darwin":
                cmd = ["cc", "-fPIC", "-bundle", "-undefined", "dynamic_lookup", "-o", str(out), str(TEST), "-lsqlite3"]
            else:
                cmd = ["cc", "-fPIC", "-shared", "-o", str(out), str(TEST), "-lsqlite3"]
            subprocess.run(cmd, check=True, capture_output=True)
            example = ROOT / "examples/sqlite-store"
            init.write_text(f"package.path={json.dumps(str(example) + '/?.lua;')} .. package.path\npackage.cpath={json.dumps(str(module) + '/?.so;')} .. package.cpath\nlocal store=require('sqlite-store')\nreturn {{{{name='interactive-resume-example',opts={{path={json.dumps(str(dbpath))}}},setup=function(opts) store.install(mote,opts) end}}}}\n")
        else:
            init.write_text(f"package.path={json.dumps(str(BUNDLED) + '/?.lua;')} .. package.path\nreturn {{{{name='bundled.store',opts={{backend='sqlite'}}}}}}\n")
        actual = dbpath.stat().st_size
    (root / "ready").write_text("ready\n")
    return actual, count, exchanges


def clean(data):
    return re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07]*(?:\x07|\x1b\\)", b"", data)


def seed_fresh(root):
    (root / "store").mkdir(parents=True)
    (root / "work").mkdir()
    (root / "home").mkdir()
    init = root / "init.lua"
    init.write_text(f"package.path={json.dumps(str(BUNDLED) + '/?.lua;')} .. package.path\nreturn {{{{name='bundled.store',opts={{backend='sqlite'}}}}}}\n")
    (root / "ready").write_text("ready\\n")


def measure(binary, root, backend, mode, timeout):
    pid, fd = pty.fork()
    if pid == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
        attrs = termios.tcgetattr(0)
        attrs[3] &= ~termios.ECHO
        termios.tcsetattr(0, termios.TCSANOW, attrs)
        env = os.environ.copy()
        env.update(MOTE_RESUME_ROOT=str(root), MOTE_RESUME_STORE=backend, MOTE_RESUME_MODE=mode, TERM="xterm-256color", COLUMNS="100", LINES="30")
        os.execve(str(binary), [str(binary), "--ignored", "--exact", "interactive_resume_probe", "--nocapture"], env)
    start = time.monotonic()
    buf = bytearray()
    startup = visible = echo = None
    sent_early = False
    try:
        while time.monotonic() - start < timeout:
            if not select.select([fd], [], [], .02)[0]:
                continue
            try:
                data = os.read(fd, 65536)
            except OSError:
                break
            if not data:
                break
            buf.extend(data)
            text = clean(bytes(buf))
            elapsed = time.monotonic() - start
            if startup is None and b"Write a message" in text:
                startup = elapsed
                os.write(fd, TOKEN.encode())
                sent_early = True
            normalized = re.sub(r"[^A-Za-z0-9_]", "", text.decode("utf-8", errors="ignore"))
            if sent_early and startup is not None and echo is None and TOKEN in normalized:
                echo = elapsed
            if visible is None and MARKER.encode() in text:
                visible = elapsed
            if echo is not None and (mode == "fresh" or visible is not None):
                break
        if startup is None or echo is None or (mode == "resume" and visible is None):
            raise RuntimeError(f"timeout after {timeout}s; mode={mode}; prompt={startup}; transcript={visible}; early_echo={echo}; tail={clean(bytes(buf))[-600:]!r}")
        os.write(fd, b"\x03")
        time.sleep(.1)
        os.write(fd, b"\x03")
        os.write(fd, b"\x04")
        deadline = time.monotonic() + 10
        status = None
        while time.monotonic() < deadline:
            try:
                done, status = os.waitpid(pid, os.WNOHANG)
            except ChildProcessError:
                done = pid
            if done == pid:
                break
            if select.select([fd], [], [], .05)[0]:
                try:
                    buf.extend(os.read(fd, 65536))
                except OSError:
                    pass
        if status is None:
            raise RuntimeError("test did not exit within 10s after interrupt")
        if status != 0:
            raise RuntimeError(f"test exited {status}: {clean(bytes(buf))[-600:]!r}")
        return startup, echo, visible, len(buf)
    finally:
        try:
            os.close(fd)
        except OSError:
            pass
        try:
            os.kill(pid, 9)
        except ProcessLookupError:
            pass
        try:
            os.waitpid(pid, 0)
        except ChildProcessError:
            pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sizes", nargs="+", type=int, default=[10, 100, 1000])
    ap.add_argument("--timeout", type=int, default=30)
    ap.add_argument("--backends", nargs="+", choices=("jsonl", "sqlite-example", "sqlite"), default=("jsonl", "sqlite-example", "sqlite"))
    ap.add_argument("--repeat", type=int, default=1)
    ap.add_argument("--fresh-repeat", type=int, default=3)
    a = ap.parse_args()
    flag = "-Wl,-export_dynamic" if os.uname().sysname == "Darwin" else "-Wl,--export-dynamic"
    subprocess.run(["cargo", "rustc", "--release", "--test", "interactive_resume_bench", "--", "-C", f"link-arg={flag}"], cwd=ROOT, check=True)
    binaries = sorted((ROOT / "target/release/deps").glob("interactive_resume_bench-*"), key=lambda p: p.stat().st_mtime)
    binary = next(p for p in reversed(binaries) if p.is_file() and os.access(p, os.X_OK))
    print(f"binary={binary}; {subprocess.check_output(['rustc', '--version'], text=True).strip()}", flush=True)
    for size in a.sizes:
        for backend in a.backends:
            for trial in range(1, a.repeat + 1):
                with tempfile.TemporaryDirectory(prefix="mote-resume-bench-") as tmp:
                    root = pathlib.Path(tmp)
                    actual, count, exchanges = seed(root, backend, size)
                    prompt, echo, visible, nbytes = measure(binary, root, backend, "resume", a.timeout)
                    print(f"{size} MiB {backend} resume trial={trial}/{a.repeat}: bytes={actual} records={count} exchanges={exchanges} resume_prompt_ms={prompt*1000:.2f} early_input_echo_ms={echo*1000:.2f} transcript_visible_ms={visible*1000:.2f} pty_bytes={nbytes}", flush=True)
    for trial in range(1, a.fresh_repeat + 1):
        with tempfile.TemporaryDirectory(prefix="mote-fresh-bench-") as tmp:
            root = pathlib.Path(tmp)
            seed_fresh(root)
            prompt, echo, _, nbytes = measure(binary, root, "sqlite", "fresh", a.timeout)
            print(f"fresh create trial={trial}/{a.fresh_repeat}: prompt_ms={prompt*1000:.2f} early_input_echo_ms={echo*1000:.2f} pty_bytes={nbytes}", flush=True)


if __name__ == "__main__":
    main()
