//! The benchmarks measure long sessions that are not written by the store, as
//! that takes too long. This keeps those fixtures like the store's own.

use std::io::Write as _;
use std::path::Path;

use mote::contracts::{
    Call, Entry, ExtensionEntry, Outcome, Record, RecordData, SessionBackend as _, Status,
};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::scripted::reply;
use crate::seeded_store::{open, seed};

fn entries() -> Vec<Entry> {
    let calls = ["c1", "c2"].map(|id| Call {
        id: id.into(),
        name: "read".into(),
        args: r#"{"path":"a.rs"}"#.into(),
    });
    vec![
        Entry::User("Look at \"it\", please\nnow. é漢".into()),
        Entry::Assistant(reply("I look at it.", calls.into())),
        Entry::Tool(Outcome::new("c1", Status::Succeeded, "one")),
        Entry::Tool(Outcome::new("c2", Status::Failed, "")),
        Entry::Assistant(reply("Done.", Vec::new())),
        Entry::Extension(ExtensionEntry {
            owner: "provider.management".into(),
            kind: "model_selection".into(),
            payload: json!({"connection": "c", "model": "m", "account": null}),
        }),
    ]
}

/// All of the database but the times.
fn rows(root: &Path) -> Vec<Value> {
    let database = Connection::open(root.join("sessions.sqlite3")).unwrap();
    let mut rows = Vec::new();
    for query in [
        "SELECT json_array(type, name, sql) FROM sqlite_master ORDER BY name",
        "SELECT json_array(id, directory, parent, forked_through, confirmed, \
         created_at > 0, updated_at > 0) FROM sessions",
        "SELECT json_array(session_id, pos, json(encoded), json(metadata)) FROM records ORDER BY pos",
        "SELECT json_array(session_id, pos, owner, key) FROM extension_keys ORDER BY pos, key",
        "SELECT json_array(user_version) FROM pragma_user_version",
    ] {
        let mut query = database.prepare(query).unwrap();
        let found = query.query_map([], |row| row.get::<_, String>(0)).unwrap();
        // Parsed, because the order of keys means nothing.
        rows.extend(found.map(|row| serde_json::from_str::<Value>(&row.unwrap()).unwrap()));
    }
    rows
}

#[tokio::test]
async fn a_seeded_session_is_what_the_store_writes() {
    let root = tempfile::tempdir().unwrap();
    let (written, seeded) = (root.path().join("written"), root.path().join("seeded"));
    let directory = Path::new("/synthetic/work");
    let transcript = root.path().join("transcript.jsonl");
    let mut file = std::fs::File::create(&transcript).unwrap();
    let header = json!({"mote_header": 1, "id": "bench", "directory": directory});
    writeln!(file, "{header}").unwrap();

    let (_host, store) = open(&written).await;
    store.create("bench", directory).await.unwrap();
    for (index, entry) in entries().into_iter().enumerate() {
        let pos = index as u64 + 1;
        let record = Record { pos, entry };
        let line = serde_json::to_string(&RecordData::from(&record)).unwrap();
        writeln!(file, "{line}").unwrap();
        store.append(record).await.unwrap();
    }
    assert_eq!(seed(&seeded, "bench", directory, &transcript).await, 6);
    assert_eq!(rows(&seeded), rows(&written));
}
