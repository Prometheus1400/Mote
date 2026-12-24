#!/usr/bin/env python3
"""Bulk seed the production bundled SQLite schema from a JSONL fixture."""
import json
import pathlib
import re
import sqlite3
import sys

path, session_id, directory, fixture = sys.argv[1:]
source = pathlib.Path(__file__).resolve().parents[2] / "bundled/store/sqlite.lua"
statements = re.findall(r"\{sql=\[\[(.*?)\]\]\}", source.read_text(), re.DOTALL)
statements += re.findall(r"\{sql='(.*?)'\}", source.read_text(), re.DOTALL)
if not statements:
    raise RuntimeError(f"could not extract schema from {source}")
connection = sqlite3.connect(path)
connection.execute("PRAGMA journal_mode=DELETE")
connection.execute("PRAGMA synchronous=OFF")
for statement in statements:
    connection.execute(statement)
count = 0
with open(fixture, encoding="utf-8") as records:
    next(records)  # JSONL header
    with connection:
        connection.execute("INSERT INTO sessions VALUES(?,?,?,?,?)", (session_id, directory, None, None, 0))
        batch = []
        keys = []
        for line in records:
            record = json.loads(line)
            entry = record["entry"]
            kind = entry["kind"]
            if kind == "assistant":
                metadata = {"kind": kind, "calls": [call["id"] for call in entry.get("reply", {}).get("calls", [])]}
            elif kind == "tool" and entry.get("outcome", {}).get("id") is not None:
                metadata = {"kind": kind, "outcome_id": entry["outcome"]["id"]}
            else:
                metadata = {"kind": kind}
            batch.append((session_id, record["pos"], line.rstrip("\n"), json.dumps(metadata, separators=(",", ":"))))
            if kind == "extension":
                keys.extend((session_id, record["pos"], entry["owner"], key) for key in entry["payload"])
            count += 1
            if len(batch) >= 1000:
                connection.executemany("INSERT INTO records VALUES(?,?,?,?)", batch)
                batch.clear()
            if len(keys) >= 1000:
                connection.executemany("INSERT INTO extension_keys VALUES(?,?,?,?)", keys)
                keys.clear()
        if batch:
            connection.executemany("INSERT INTO records VALUES(?,?,?,?)", batch)
        if keys:
            connection.executemany("INSERT INTO extension_keys VALUES(?,?,?,?)", keys)
        connection.execute("UPDATE sessions SET confirmed=? WHERE id=?", (count, session_id))
connection.close()
print(count)
