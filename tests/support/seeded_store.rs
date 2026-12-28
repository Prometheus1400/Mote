//! A long session in the store that Mote uses by default, for measurements.
//!
//! The store itself makes the database and the session, so its schema is never
//! repeated here. Only the records are written directly, because one
//! transaction for each takes too long. `bench_fixtures` checks that they are
//! what the store writes.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::Arc;

use mote::contracts::SessionBackend;
use mote::extensions::host::{Loaded, load};
use mote::store::{BUNDLED_OWNER, FileByteStore, LuaSessionBackend, bundled};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

/// The default store on `root`. The host has to live as long as the store.
pub async fn open(root: &Path) -> (Loaded, LuaSessionBackend) {
    std::fs::create_dir_all(root).unwrap();
    let loaded = load(None, bundled()).await.unwrap();
    let files = Arc::new(FileByteStore::new(root).unwrap());
    let backend = LuaSessionBackend::new(loaded.host.clone(), BUNDLED_OWNER)
        .with_store_io(files)
        .with_latest(true);
    (loaded, backend)
}

/// Save the records of `transcript` as session `id`. The file is what the JSONL
/// store writes: a header, then a record on each line. Returns their number.
pub async fn seed(root: &Path, id: &str, directory: &Path, transcript: &Path) -> u64 {
    let (_host, backend) = open(root).await;
    backend.create(id, directory).await.unwrap();

    let mut database = Connection::open(root.join("sessions.sqlite3")).unwrap();
    database.pragma_update(None, "synchronous", "OFF").unwrap();
    let transaction = database.transaction().unwrap();
    let (mut count, mut last) = (0i64, String::new());
    {
        let mut record = transaction
            .prepare("INSERT INTO records(session_id,pos,encoded,metadata) VALUES(?1,?2,?3,?4)")
            .unwrap();
        let mut key = transaction
            .prepare("INSERT INTO extension_keys(session_id,pos,owner,key) VALUES(?1,?2,?3,?4)")
            .unwrap();
        let file = BufReader::new(std::fs::File::open(transcript).unwrap());
        for line in file.lines().skip(1) {
            let line = line.unwrap();
            let value: Value = serde_json::from_str(&line).unwrap();
            count += 1;
            assert_eq!(value["pos"], count, "records are in order");
            let entry = &value["entry"];
            record
                .execute(params![id, count, line, metadata(entry).to_string()])
                .unwrap();
            if entry["kind"] == "extension" {
                for name in entry["payload"].as_object().unwrap().keys() {
                    let owner = entry["owner"].as_str().unwrap();
                    key.execute(params![id, count, owner, name]).unwrap();
                }
            }
            last = line;
        }
    }
    let changed = transaction
        .execute(
            "UPDATE sessions SET confirmed=?1 WHERE id=?2",
            params![count, id],
        )
        .unwrap();
    assert_eq!(changed, 1);
    transaction.commit().unwrap();
    drop(database);

    let count = count as u64;
    // Read it back as Mote does, so nothing is measured on a broken fixture.
    let (_host, backend) = open(root).await;
    let opened = backend.open(id).await.unwrap().descriptor;
    assert_eq!(opened.confirmed, count);
    let first = count.saturating_sub(9).max(1);
    let page = backend.read(id, first, count).await.unwrap();
    assert_eq!(page.records.len() as u64, count - first + 1);
    let read = mote::contracts::RecordData::from(page.records.last().unwrap());
    let last: Value = serde_json::from_str(&last).unwrap();
    assert_eq!(serde_json::to_value(read).unwrap()["pos"], last["pos"]);
    count
}

/// What the store keeps beside a record.
fn metadata(entry: &Value) -> Value {
    let kind = &entry["kind"];
    match kind.as_str().unwrap() {
        "assistant" => {
            let calls = entry["reply"]["calls"].as_array();
            let calls: Vec<&Value> = calls
                .into_iter()
                .flatten()
                .map(|call| &call["id"])
                .collect();
            json!({"kind": kind, "calls": calls})
        }
        "tool" => json!({"kind": kind, "outcome_id": entry["outcome"]["id"]}),
        _ => json!({"kind": kind}),
    }
}
