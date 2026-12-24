#!/usr/bin/env python3
"""Measure indexed prototype queries in one open SQLite connection."""
import sqlite3
import statistics
import sys
import time

path, session_id, recent, old = sys.argv[1:]
db = sqlite3.connect(path)
queries = {
    "recent": (session_id, int(recent)),
    "old": (session_id, int(old)),
    "absent": ("absent-session", int(recent)),
    "checkpoint": (session_id, int(recent)),
}
for name, args in queries.items():
    samples = []
    for _ in range(101):
        start = time.perf_counter_ns()
        if name == "checkpoint":
            db.execute("SELECT payload FROM mote_compaction_checkpoints WHERE session_id=? AND covered_through<=? ORDER BY covered_through DESC LIMIT 1", args).fetchone()
        else:
            db.execute("SELECT connection,account,model,pos FROM mote_model_selections WHERE session_id=? AND pos<=? ORDER BY pos DESC LIMIT 1", args).fetchone()
        samples.append(time.perf_counter_ns() - start)
    print(name, int(statistics.median(samples)))
db.close()
