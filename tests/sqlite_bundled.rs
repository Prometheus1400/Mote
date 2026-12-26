//! Offline conformance checks for the bundled SQLite and JSONL policies.
use std::path::Path;
use std::sync::Arc;

use mote::contracts::{Entry, ExtensionEntry, ForkRequest, Record, Reply, SessionBackend};
use mote::extensions::host::{self, ROLE_SESSION_STORE};
use mote::store::{BUNDLED_OWNER, FileByteStore, LuaSessionBackend, bundled};
use serde_json::json;
use tempfile::TempDir;

async fn run_policy(backend_name: &str, indexed_latest: bool) -> Vec<Record> {
    let temp = TempDir::new().unwrap();
    let store_root = temp.path().join("store");
    let io = Arc::new(FileByteStore::new(&store_root).unwrap());
    let init = temp.path().join("init.lua");
    std::fs::write(
        &init,
        format!("return {{{{name='bundled.store',opts={{{{backend='{backend_name}'}}}}}}}}"),
    )
    .unwrap();
    let loaded = host::load(Some(&init), bundled()).await.unwrap();
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(loaded.selected(ROLE_SESSION_STORE), Some(BUNDLED_OWNER));
    let backend = LuaSessionBackend::new(loaded.host.clone(), BUNDLED_OWNER)
        .with_store_io(io.clone())
        .with_latest(indexed_latest);

    backend
        .create("s1", Path::new("/work/project"))
        .await
        .unwrap();
    backend
        .append(Record {
            pos: 1,
            entry: Entry::User("prompt".into()),
        })
        .await
        .unwrap();
    backend
        .append(Record {
            pos: 2,
            entry: Entry::Extension(ExtensionEntry {
                owner: "bundled.context".into(),
                kind: "state".into(),
                payload: json!({"covered_through": 1, "nullable": null}),
            }),
        })
        .await
        .unwrap();
    backend
        .append(Record {
            pos: 3,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "answer".into(),
                calls: vec![],
            }),
        })
        .await
        .unwrap();

    let latest = backend
        .latest("s1", 2, "bundled.context", "covered_through")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.pos, 2);
    assert!(
        backend
            .latest("s1", 1, "bundled.context", "covered_through")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        backend
            .latest("s1", 2, "bundled.context", "missing")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        backend
            .latest("s1", 2, "bundled.context", "nullable")
            .await
            .unwrap()
            .unwrap()
            .pos,
        2
    );

    let child = backend
        .fork(ForkRequest {
            parent: "s1".into(),
            through: 3,
            directory_override: None,
        })
        .await
        .unwrap();
    assert_eq!(child.lineage.parent.as_deref(), Some("s1"));
    backend
        .append(Record {
            pos: 4,
            entry: Entry::User("later".into()),
        })
        .await
        .unwrap();
    let page = backend.read(&child.id, 1, 9).await.unwrap();
    assert_eq!(page.records.len(), 3);
    assert_eq!(page.records[1], latest);
    assert_eq!(
        backend
            .latest(&child.id, 2, "bundled.context", "covered_through")
            .await
            .unwrap(),
        Some(latest)
    );

    if backend_name == "sqlite" {
        assert!(store_root.join("sessions.sqlite3").exists());
        let error = backend.open("jsonl-only-session").await.unwrap_err();
        let message = format!("{error:?}");
        assert!(message.contains("opts.backend='jsonl'"), "{message}");
    }

    drop(backend);
    drop(loaded);
    let restarted = host::load(Some(&init), bundled()).await.unwrap();
    assert!(
        restarted.diagnostics.is_empty(),
        "{:?}",
        restarted.diagnostics
    );
    let reopened = LuaSessionBackend::new(restarted.host.clone(), BUNDLED_OWNER)
        .with_store_io(io)
        .with_latest(indexed_latest);
    reopened.open("s1").await.unwrap();
    assert_eq!(
        reopened.read(&child.id, 1, 9).await.unwrap().records,
        page.records
    );
    assert_eq!(reopened.read("s1", 1, 9).await.unwrap().records.len(), 4);
    if backend_name == "sqlite" {
        let connection = rusqlite::Connection::open(store_root.join("sessions.sqlite3")).unwrap();
        let tx = connection.unchecked_transaction().unwrap();
        tx.execute(
            "DELETE FROM extension_keys WHERE session_id=? AND pos=?",
            rusqlite::params!["s1", 2],
        )
        .unwrap();
        tx.execute(
            "DELETE FROM records WHERE session_id=? AND pos=?",
            rusqlite::params!["s1", 2],
        )
        .unwrap();
        tx.commit().unwrap();
        let error = reopened.read("s1", 1, 4).await.unwrap_err();
        assert!(format!("{error:?}").contains("missing record 2"));
        let beyond_tail = reopened.read("s1", 5, 9).await.unwrap();
        assert!(beyond_tail.records.is_empty());
        assert_eq!(beyond_tail.next, None);
    }
    page.records
}

#[tokio::test]
async fn bundled_policies_conform_and_index_matches_fallback() {
    let jsonl = run_policy("jsonl", false).await;
    let sqlite_indexed = run_policy("sqlite", true).await;
    let sqlite_fallback = run_policy("sqlite", false).await;
    assert_eq!(sqlite_indexed, jsonl);
    assert_eq!(sqlite_fallback, sqlite_indexed);
}

#[tokio::test]
async fn extension_index_failure_rolls_back_record_and_confirmation() {
    let temp = TempDir::new().unwrap();
    let store_root = temp.path().join("store");
    let io = Arc::new(FileByteStore::new(&store_root).unwrap());
    let loaded = host::load(None, bundled()).await.unwrap();
    let backend = LuaSessionBackend::new(loaded.host.clone(), BUNDLED_OWNER)
        .with_store_io(io)
        .with_latest(true);
    backend
        .create("s1", Path::new("/work/project"))
        .await
        .unwrap();
    backend
        .append(Record {
            pos: 1,
            entry: Entry::User("before".into()),
        })
        .await
        .unwrap();

    let connection = rusqlite::Connection::open(store_root.join("sessions.sqlite3")).unwrap();
    connection.execute_batch(
        "CREATE TRIGGER reject_extension_index BEFORE INSERT ON extension_keys BEGIN SELECT RAISE(ABORT, 'index blocked'); END;",
    ).unwrap();
    let failed = backend
        .append(Record {
            pos: 2,
            entry: Entry::Extension(ExtensionEntry {
                owner: "bundled.context".into(),
                kind: "state".into(),
                payload: json!({"key": "value"}),
            }),
        })
        .await;
    assert!(failed.is_err());
    let page = backend.read("s1", 1, 9).await.unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.next, None);
    connection
        .execute_batch("DROP TRIGGER reject_extension_index;")
        .unwrap();
    assert_eq!(
        backend
            .append(Record {
                pos: 2,
                entry: Entry::User("after rollback".into())
            })
            .await
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn unknown_backend_name_is_rejected() {
    let temp = TempDir::new().unwrap();
    let init = temp.path().join("init.lua");
    std::fs::write(
        &init,
        "return {{name='bundled.store',opts={backend='mystery'}}}",
    )
    .unwrap();
    let loaded = host::load(Some(&init), bundled()).await.unwrap();
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("mystery"))
    );
}
