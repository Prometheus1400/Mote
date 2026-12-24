#!/usr/bin/env python3
"""Bulk seed the SQLite benchmark fixture outside timed store operations."""
import json
import sqlite3
import sys

path, session_id, directory, fixture, mode = sys.argv[1:]
connection = sqlite3.connect(path)
connection.execute("PRAGMA journal_mode=DELETE")
connection.execute("PRAGMA synchronous=OFF")
connection.executescript("""
CREATE TABLE mote_sessions(id TEXT PRIMARY KEY NOT NULL, directory TEXT NOT NULL,
  parent TEXT, forked_through INTEGER, confirmed INTEGER NOT NULL);
CREATE TABLE mote_records(session_id TEXT NOT NULL REFERENCES mote_sessions(id),
  pos INTEGER NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(session_id,pos));
""")
count = 0
with open(fixture, encoding="utf-8") as records:
    header = json.loads(next(records))
    with connection:
        connection.execute("INSERT INTO mote_sessions VALUES(?,?,?,?,?)",
                           (session_id, directory, None, None, 0))
        for line in records:
            record = json.loads(line)
            count += 1
            connection.execute("INSERT INTO mote_records VALUES(?,?,?)",
                               (session_id, record["pos"], line.rstrip("\n")))
            entry = record["entry"]
            if mode == "indexed" and entry.get("kind") == "extension":
                payload = entry.get("payload", {})
                if entry.get("entry_kind") == "model_selection":
                    connection.execute("""CREATE TABLE IF NOT EXISTS mote_model_selections(
                      session_id TEXT NOT NULL,pos INTEGER NOT NULL,connection TEXT NOT NULL,
                      account TEXT,model TEXT NOT NULL,PRIMARY KEY(session_id,pos))""")
                    connection.execute("INSERT INTO mote_model_selections VALUES(?,?,?,?,?)",
                      (session_id, record["pos"], payload["connection"],
                       payload.get("account"), payload["model"]))
                elif entry.get("entry_kind") == "summary":
                    connection.execute("""CREATE TABLE IF NOT EXISTS mote_compaction_checkpoints(
                      session_id TEXT NOT NULL,covered_through INTEGER NOT NULL,payload TEXT NOT NULL,
                      PRIMARY KEY(session_id,covered_through))""")
                    connection.execute("INSERT INTO mote_compaction_checkpoints VALUES(?,?,?)",
                      (session_id, payload["covered_through"], line.rstrip("\n")))
        connection.execute("UPDATE mote_sessions SET confirmed=? WHERE id=?",
                           (count, session_id))
if mode == "indexed":
    connection.execute("CREATE INDEX mote_model_latest ON mote_model_selections(session_id,pos DESC)")
connection.close()
print(count)
